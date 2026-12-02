use std::{
    cell::RefCell,
    collections::HashMap,
    ops::Range,
    rc::{Rc, Weak},
};

use super::{ClassDef, EvalSource, FuncDef};

pub(super) enum ParsedDefinition {
    Function(Weak<FuncDef>),
    Class(Weak<ClassDef>),
}

pub(super) type DefinitionSpan = (ParsedDefinition, Range<u32>);

#[derive(Clone)]
enum SourceText {
    Utf8(Rc<str>),
    Utf16(Rc<[u16]>),
}

#[derive(Clone)]
pub(crate) struct ParsedSource {
    source: SourceText,
    range: Range<usize>,
}

impl ParsedSource {
    pub(crate) fn text(&self) -> EvalSource<'_> {
        match &self.source {
            SourceText::Utf8(text) => EvalSource::Utf8(&text[self.range.clone()]),
            SourceText::Utf16(text) => EvalSource::Utf16(&text[self.range.clone()]),
        }
    }
}

// The parsed AST exposes struct literals to embedders. Keep optional
// reflection metadata beside live definitions without changing that API.
#[derive(Default)]
struct ParsedSources {
    functions: HashMap<*const FuncDef, (Weak<FuncDef>, ParsedSource)>,
    classes: HashMap<*const ClassDef, (Weak<ClassDef>, ParsedSource)>,
    definitions_since_prune: usize,
    bytes_since_prune: usize,
}

impl ParsedSources {
    fn prune_if_needed(&mut self) {
        let current = self.functions.len() + self.classes.len();
        let previous = current.saturating_sub(self.definitions_since_prune);
        if self.definitions_since_prune >= previous / 2 + 64 || self.bytes_since_prune >= 512 * 1024
        {
            self.functions
                .retain(|_, (definition, _)| definition.strong_count() != 0);
            self.classes
                .retain(|_, (definition, _)| definition.strong_count() != 0);
            self.definitions_since_prune = 0;
            self.bytes_since_prune = 0;
        }
    }
}

thread_local! {
    static PARSED_SOURCES: RefCell<ParsedSources> = RefCell::default();
}

pub(crate) fn parsed_function_source(definition: &Rc<FuncDef>) -> Option<ParsedSource> {
    PARSED_SOURCES.with_borrow(|sources| {
        sources
            .functions
            .get(&Rc::as_ptr(definition))
            .map(|(_, source)| source.clone())
    })
}

pub(crate) fn parsed_class_source(definition: &ClassDef) -> Option<ParsedSource> {
    PARSED_SOURCES.with_borrow(|sources| {
        sources
            .classes
            .get(&std::ptr::from_ref(definition))
            .map(|(_, source)| source.clone())
    })
}

pub(super) fn retain(source: EvalSource<'_>, offset: u32, spans: Vec<DefinitionSpan>) {
    let has_live_source = spans.iter().any(|(definition, _)| match definition {
        ParsedDefinition::Function(definition) => definition.strong_count() != 0,
        ParsedDefinition::Class(definition) => definition.strong_count() != 0,
    });
    PARSED_SOURCES.with_borrow_mut(|sources| {
        sources.prune_if_needed();
        if !has_live_source {
            return;
        }
        let (text, offsets, bytes) = match source {
            EvalSource::Utf8(text) => {
                let offsets = (!text.is_ascii()).then(|| {
                    text.char_indices()
                        .map(|(byte, _)| byte)
                        .chain([text.len()])
                        .collect::<Vec<_>>()
                });
                (SourceText::Utf8(text.into()), offsets, text.len())
            }
            EvalSource::Utf16(text) => {
                let mut unit = 0;
                let mut offsets = Vec::new();
                for character in char::decode_utf16(text.iter().copied()) {
                    offsets.push(unit);
                    unit += character.map_or(1, char::len_utf16);
                }
                offsets.push(unit);
                (
                    SourceText::Utf16(text.into()),
                    Some(offsets),
                    text.len() * 2,
                )
            }
        };
        let index = |position: u32| {
            let position = (position - offset) as usize;
            offsets
                .as_ref()
                .map_or(position, |offsets| offsets[position])
        };
        sources.bytes_since_prune += bytes;
        let metadata = |span: Range<u32>| ParsedSource {
            source: text.clone(),
            range: index(span.start)..index(span.end),
        };
        for (definition, span) in spans {
            match definition {
                ParsedDefinition::Function(definition) if definition.strong_count() != 0 => {
                    sources
                        .functions
                        .insert(definition.as_ptr(), (definition, metadata(span)));
                    sources.definitions_since_prune += 1;
                }
                ParsedDefinition::Class(definition) if definition.strong_count() != 0 => {
                    sources
                        .classes
                        .insert(definition.as_ptr(), (definition, metadata(span)));
                    sources.definitions_since_prune += 1;
                }
                _ => {}
            }
        }
    });
}
