use std::{
    collections::{HashMap, HashSet},
    fmt,
    rc::Rc,
};

use crate::{FuncDef, Stmt, Utf16LiteralKind, syntax::compile_module};

pub(crate) mod runtime;
pub use runtime::ModuleEvaluation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModulePhase {
    Evaluation,
    Defer,
    Source,
}

/// Static request as written by the module, with lossless ECMAScript strings.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModuleRequest {
    pub specifier: Vec<u16>,
    pub attributes: Vec<(Vec<u16>, Vec<u16>)>,
    pub phase: ModulePhase,
}

/// The host assigns a canonical identity to each module in a graph.
pub struct ModuleSource {
    pub id: String,
    pub contents: ModuleContents,
}

pub enum ModuleContents {
    JavaScript(String),
    Json(String),
    Text(String),
    /// Raw host bytes exported as a Uint8Array backed by an immutable ArrayBuffer.
    Bytes(Vec<u8>),
    Source(ModuleSourceData),
    /// The host provides the export names for its non-JavaScript module record.
    Synthetic(Vec<Rc<str>>),
}

/// Opaque source supplied by a host, with the ECMAScript source-object brand.
#[derive(Clone, Debug)]
pub struct ModuleSourceData {
    pub class_name: Rc<str>,
    pub bytes: Rc<[u8]>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum ModuleError {
    /// Syntax errors in the entry source occur before dependency resolution.
    EntrySyntax {
        module: String,
        message: String,
    },
    Syntax {
        module: String,
        message: String,
    },
    Load {
        module: String,
        message: String,
    },
}

impl fmt::Display for ModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EntrySyntax { module, message } | Self::Syntax { module, message } => {
                write!(f, "{module}: {message}")
            }
            Self::Load { module, message } => write!(f, "{module}: cannot load module: {message}"),
        }
    }
}

impl std::error::Error for ModuleError {}

/// A statically linked graph. Linking validates imports and re-exports and
/// retains module bodies for later instantiation and evaluation.
#[derive(Clone)]
pub struct ModuleGraph {
    modules: Vec<ModuleRecord>,
    identities: HashMap<String, usize>,
    link_order: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedExport<'a> {
    pub module: &'a str,
    pub binding: ModuleBinding,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleBinding {
    Named(Rc<str>),
    Namespace,
    DeferredNamespace,
    Source,
}

#[derive(Clone, Default)]
struct ModuleRecord {
    id: String,
    code: Option<Rc<FuncDef>>,
    requests: Vec<(ModuleRequest, usize)>,
    imports: Vec<(Rc<str>, Imported)>,
    exports: Vec<(Rc<str>, Exported)>,
    stars: Vec<usize>,
    data: ModuleData,
}

impl ModuleRecord {
    fn body(&self) -> &[Stmt] {
        self.code.as_ref().map_or(&[], |code| code.body.as_slice())
    }

    fn has_await(&self) -> bool {
        self.code.as_ref().is_some_and(|code| code.is_async)
    }
}
#[derive(Clone, Default)]
enum ModuleData {
    #[default]
    JavaScript,
    Json(crate::json::Node),
    Text(String),
    Bytes(Rc<[u8]>),
    Source(ModuleSourceData),
    Host,
}

#[derive(Clone)]
struct Imported {
    module: usize,
    binding: ModuleBinding,
}

#[derive(Clone)]
enum Exported {
    Local(Rc<str>),
    Indirect(Imported),
}

#[derive(PartialEq, Eq)]
struct Binding {
    module: usize,
    binding: ModuleBinding,
}

enum Resolution {
    Missing,
    Ambiguous,
    Binding(Binding),
}

impl ModuleGraph {
    pub fn link(
        entry: ModuleSource,
        mut load: impl FnMut(&str, &ModuleRequest) -> Result<ModuleSource, ModuleError>,
    ) -> Result<Self, ModuleError> {
        let mut graph = Self {
            modules: Vec::new(),
            identities: HashMap::new(),
            link_order: Vec::new(),
        };
        graph.load(entry, &mut load, true)?;
        graph.validate()?;
        Ok(graph)
    }

    pub fn module_count(&self) -> usize {
        self.modules.len()
    }

    pub fn statements(&self, id: &str) -> Option<&[Stmt]> {
        self.identities
            .get(id)
            .map(|&index| self.modules[index].body())
    }

    /// Static dependencies in source order, including side-effect imports.
    pub fn requests(&self, id: &str) -> Option<impl Iterator<Item = (&ModuleRequest, &str)>> {
        let record = &self.modules[*self.identities.get(id)?];
        Some(
            record
                .requests
                .iter()
                .map(|(request, index)| (request, self.modules[*index].id.as_str())),
        )
    }

    pub fn resolve_export(&self, id: &str, export: &str) -> Option<ResolvedExport<'_>> {
        let module = *self.identities.get(id)?;
        let Resolution::Binding(binding) =
            self.resolve(module, &Rc::from(export), &mut HashSet::new())
        else {
            return None;
        };
        Some(ResolvedExport {
            module: &self.modules[binding.module].id,
            binding: binding.binding,
        })
    }

    fn load(
        &mut self,
        source: ModuleSource,
        host: &mut impl FnMut(&str, &ModuleRequest) -> Result<ModuleSource, ModuleError>,
        entry: bool,
    ) -> Result<usize, ModuleError> {
        let ModuleSource { id, contents } = source;
        if let Some(&index) = self.identities.get(&id) {
            return Ok(index);
        }
        let index = self.modules.len();
        self.identities.insert(id.clone(), index);
        self.modules.push(ModuleRecord::default());
        let mut record = ModuleRecord {
            id,
            ..ModuleRecord::default()
        };
        let contents = match contents {
            ModuleContents::Json(text) => {
                let units: Vec<_> = text.encode_utf16().collect();
                let data = crate::json::parse(&units).map_err(|message| {
                    let module = record.id.clone();
                    if entry {
                        ModuleError::EntrySyntax { module, message }
                    } else {
                        ModuleError::Syntax { module, message }
                    }
                })?;
                record.data = ModuleData::Json(data);
                ModuleContents::Synthetic(vec!["default".into()])
            }
            ModuleContents::Text(value) => {
                record.data = ModuleData::Text(value);
                ModuleContents::Synthetic(vec!["default".into()])
            }
            ModuleContents::Bytes(bytes) => {
                record.data = ModuleData::Bytes(bytes.into());
                ModuleContents::Synthetic(vec!["default".into()])
            }
            ModuleContents::Source(source) => {
                record.data = ModuleData::Source(source);
                ModuleContents::Synthetic(Vec::new())
            }
            ModuleContents::Synthetic(names) => {
                record.data = ModuleData::Host;
                ModuleContents::Synthetic(names)
            }
            other => other,
        };
        let text = match contents {
            ModuleContents::JavaScript(text) => text,
            ModuleContents::Synthetic(names) => {
                record.exports.extend(
                    names
                        .into_iter()
                        .map(|name| (name.clone(), Exported::Local(name))),
                );
                self.modules[index] = record;
                self.link_order.push(index);
                return Ok(index);
            }
            ModuleContents::Json(_)
            | ModuleContents::Text(_)
            | ModuleContents::Bytes(_)
            | ModuleContents::Source(_) => {
                unreachable!("converted module record")
            }
        };
        let (body, literals, has_await) = compile_module(&text).map_err(|message| {
            let module = record.id.clone();
            if entry {
                ModuleError::EntrySyntax { module, message }
            } else {
                ModuleError::Syntax { module, message }
            }
        })?;
        let exact: HashMap<_, _> = literals
            .into_iter()
            .map(|literal| (literal.kind, literal.code_units))
            .collect();
        let mut dependencies = HashMap::new();
        for (statement, stmt) in body.iter().enumerate() {
            let stmt = match stmt {
                Stmt::At(_, stmt) => stmt,
                stmt => stmt,
            };
            if let Stmt::Export(_, exports) = stmt {
                record.exports.extend(
                    exports
                        .iter()
                        .map(|(local, name)| (name.clone(), Exported::Local(local.clone()))),
                );
                continue;
            }
            let (stmt, attributes) = match stmt {
                Stmt::ModuleAttributes(stmt, attributes) => (&**stmt, attributes.as_slice()),
                stmt => (stmt, &[][..]),
            };
            let (specifier, phase) = match stmt {
                Stmt::Import(path, _)
                | Stmt::ImportWithStarName(path, _)
                | Stmt::ExportFrom(path, _)
                | Stmt::ExportFromWithStarName(path, _)
                | Stmt::ExportNamespaceAsStar(path) => (path, ModulePhase::Evaluation),
                Stmt::ImportDeferred(path, _) => (path, ModulePhase::Defer),
                Stmt::ImportSource(path, _) => (path, ModulePhase::Source),
                _ => continue,
            };
            let units = |text: &str, role| {
                exact
                    .get(&role)
                    .map_or_else(|| text.encode_utf16().collect(), |units| units.to_vec())
            };
            let mut attributes: Vec<_> = attributes
                .iter()
                .enumerate()
                .map(|(attribute, (key, value))| {
                    (
                        units(
                            key,
                            Utf16LiteralKind::ModuleAttributeKey {
                                statement,
                                attribute,
                            },
                        ),
                        units(
                            value,
                            Utf16LiteralKind::ModuleAttributeValue {
                                statement,
                                attribute,
                            },
                        ),
                    )
                })
                .collect();
            attributes.sort_unstable();
            let request = ModuleRequest {
                specifier: units(specifier, Utf16LiteralKind::ModuleSpecifier { statement }),
                attributes,
                phase,
            };
            let module = if let Some(&module) = dependencies.get(&request) {
                module
            } else {
                let module = self.load(host(&record.id, &request)?, host, false)?;
                dependencies.insert(request.clone(), module);
                record.requests.push((request, module));
                module
            };
            let imported = |binding| Imported { module, binding };
            match stmt {
                Stmt::Import(_, names) | Stmt::ImportWithStarName(_, names) => {
                    let named = matches!(stmt, Stmt::ImportWithStarName(..));
                    record.imports.extend(names.iter().map(|(name, local)| {
                        let binding = import_binding(name, named);
                        (local.clone(), imported(binding))
                    }));
                }
                Stmt::ImportDeferred(_, local) => {
                    record
                        .imports
                        .push((local.clone(), imported(ModuleBinding::DeferredNamespace)));
                }
                Stmt::ImportSource(_, local) => {
                    record
                        .imports
                        .push((local.clone(), imported(ModuleBinding::Source)));
                }
                Stmt::ExportNamespaceAsStar(_) => {
                    record.exports.push((
                        "*".into(),
                        Exported::Indirect(imported(ModuleBinding::Namespace)),
                    ));
                }
                Stmt::ExportFrom(_, names) | Stmt::ExportFromWithStarName(_, names) => {
                    let named = matches!(stmt, Stmt::ExportFromWithStarName(..));
                    for (name, exported) in names {
                        if !named && name.as_ref() == "*" && exported.as_ref() == "*" {
                            record.stars.push(module);
                        } else {
                            let binding = import_binding(name, named);
                            record
                                .exports
                                .push((exported.clone(), Exported::Indirect(imported(binding))));
                        }
                    }
                }
                _ => unreachable!("matched module request"),
            }
        }
        record.code = Some(Rc::new(FuncDef {
            params: Vec::new(),
            rest: None,
            body,
            arrow: false,
            is_async: has_await,
            is_generator: false,
        }));
        self.modules[index] = record;
        self.link_order.push(index);
        Ok(index)
    }

    fn validate(&self) -> Result<(), ModuleError> {
        for &index in &self.link_order {
            let record = &self.modules[index];
            for (request, dependency) in &record.requests {
                let source = matches!(self.modules[*dependency].data, ModuleData::Source(_));
                if source != (request.phase == ModulePhase::Source) {
                    return Err(ModuleError::Syntax {
                        module: record.id.clone(),
                        message: "module source is unavailable for the requested phase".into(),
                    });
                }
            }
            let requests = record
                .exports
                .iter()
                .filter_map(|(_, export)| match export {
                    Exported::Indirect(imported) => Some(imported),
                    Exported::Local(_) => None,
                })
                .chain(record.imports.iter().map(|(_, imported)| imported));
            for imported in requests {
                let ModuleBinding::Named(name) = &imported.binding else {
                    continue;
                };
                let problem = match self.resolve(imported.module, name, &mut HashSet::new()) {
                    Resolution::Binding(_) => continue,
                    Resolution::Missing => "does not export",
                    Resolution::Ambiguous => "ambiguously exports",
                };
                return Err(ModuleError::Syntax {
                    module: record.id.clone(),
                    message: format!("{:?} {problem} {name:?}", self.modules[imported.module].id),
                });
            }
        }
        Ok(())
    }

    fn resolve(
        &self,
        module: usize,
        name: &Rc<str>,
        seen: &mut HashSet<(usize, Rc<str>)>,
    ) -> Resolution {
        if !seen.insert((module, name.clone())) {
            return Resolution::Missing;
        }
        let record = &self.modules[module];
        if let Some((_, export)) = record.exports.iter().find(|(exported, _)| exported == name) {
            let imported = match export {
                Exported::Indirect(binding) => binding,
                Exported::Local(local) => {
                    let Some((_, imported)) = record.imports.iter().find(|(name, _)| name == local)
                    else {
                        return Resolution::Binding(Binding {
                            module,
                            binding: ModuleBinding::Named(local.clone()),
                        });
                    };
                    imported
                }
            };
            return if let ModuleBinding::Named(name) = &imported.binding {
                self.resolve(imported.module, name, seen)
            } else {
                Resolution::Binding(Binding {
                    module: imported.module,
                    binding: imported.binding.clone(),
                })
            };
        }
        if name.as_ref() == "default" {
            return Resolution::Missing;
        }
        let mut found = None;
        for &star in &record.stars {
            match self.resolve(star, name, seen) {
                Resolution::Ambiguous => return Resolution::Ambiguous,
                Resolution::Missing => {}
                Resolution::Binding(binding) => {
                    if found.as_ref().is_some_and(|other| *other != binding) {
                        return Resolution::Ambiguous;
                    }
                    found = Some(binding);
                }
            }
        }
        found.map_or(Resolution::Missing, Resolution::Binding)
    }
}

fn import_binding(name: &Rc<str>, named: bool) -> ModuleBinding {
    if named || name.as_ref() != "*" {
        ModuleBinding::Named(name.clone())
    } else {
        ModuleBinding::Namespace
    }
}
