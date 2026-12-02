use baby_js::module::{
    ModuleBinding, ModuleContents, ModuleError, ModuleGraph, ModulePhase, ModuleSource,
};

fn js(id: &str, text: &str) -> ModuleSource {
    ModuleSource {
        id: id.into(),
        contents: ModuleContents::JavaScript(text.into()),
    }
}

#[test]
fn star_resolution_compares_the_original_binding_and_excludes_default() {
    let mut read = |_: &str, request: &baby_js::module::ModuleRequest| {
        let id = String::from_utf16(&request.specifier).unwrap();
        let body = match id.as_str() {
            "a" => "export { x } from 'origin';",
            "b" => "import { x as copy } from 'origin'; export { copy as x };",
            "origin" => "export let x = 2; export default 3;",
            "different" => "export let x = 4;",
            _ => panic!("unexpected dependency {id:?}"),
        };
        Ok(js(&id, body))
    };
    let diamond = ModuleGraph::link(
        js("main", "export * from 'a'; export * from 'b';"),
        &mut read,
    )
    .unwrap();
    assert_eq!(diamond.module_count(), 4);
    let resolution = diamond.resolve_export("main", "x").unwrap();
    assert_eq!(resolution.module, "origin");
    assert_eq!(resolution.binding, ModuleBinding::Named("x".into()));
    assert!(diamond.resolve_export("main", "default").is_none());

    let ambiguous = ModuleGraph::link(
        js(
            "main",
            "export * from 'a'; export * from 'different'; import { x } from 'main';",
        ),
        |referrer, request| {
            if request.specifier.iter().copied().eq("main".encode_utf16()) {
                return Ok(js("main", ""));
            }
            read(referrer, request)
        },
    );
    assert!(matches!(
        ambiguous,
        Err(ModuleError::Syntax { message, .. }) if message.contains("ambiguously")
    ));
}

#[test]
fn circular_indirect_export_fails_resolution() {
    let graph = ModuleGraph::link(js("first", "export { x } from 'second';"), |_, request| {
        match String::from_utf16(&request.specifier).unwrap().as_str() {
            "first" => Ok(js("first", "")),
            "second" => Ok(js("second", "export { x } from 'first';")),
            _ => unreachable!(),
        }
    });
    assert!(matches!(graph, Err(ModuleError::Syntax { .. })));
}

#[test]
fn loader_receives_exact_specifier_and_canonical_attributes() {
    let source = r#"import x from "\uD800" with { z: "\uDC00", a: "1" };
                    export * as ns from "other";"#;
    let graph = ModuleGraph::link(js("main", source), |referrer, request| {
        assert_eq!(referrer, "main");
        assert_eq!(request.phase, ModulePhase::Evaluation);
        if request.specifier == [0xd800] {
            assert_eq!(
                request.attributes,
                [(vec![97], vec![49]), (vec![122], vec![0xdc00])]
            );
            return Ok(ModuleSource {
                id: "synthetic".into(),
                contents: ModuleContents::Synthetic(vec!["default".into()]),
            });
        }
        Ok(js("other", ""))
    })
    .unwrap();
    assert_eq!(
        graph
            .requests("main")
            .unwrap()
            .map(|(_, id)| id)
            .collect::<Vec<_>>(),
        ["synthetic", "other"]
    );
    assert_eq!(graph.resolve_export("main", "ns").unwrap().module, "other");
    assert_eq!(
        graph.resolve_export("main", "ns").unwrap().binding,
        ModuleBinding::Namespace
    );
}

#[test]
fn evaluation_keeps_imports_and_namespace_descriptors_live() {
    let graph = ModuleGraph::link(
        js(
            "main",
            "import { count, increment } from 'counter';
             export { count, increment };
             export const noThis = this === undefined;
             export const meta = import.meta;
             export function metaAgain() { return import.meta; }
             export * as counter from 'counter';",
        ),
        |_, _| {
            Ok(js(
                "counter",
                "export let count = 4; export function increment() { return ++count; }",
            ))
        },
    )
    .unwrap();
    let mut context = baby_js::Context::new();
    let namespace = context.evaluate_module(&graph).unwrap();
    context.set_global("ns", namespace);
    let result = context
        .eval_ecmascript(
            "
        let old = Object.getOwnPropertyDescriptor(ns, 'count');
        let count = ns.increment();
        let current = Object.getOwnPropertyDescriptor(ns, 'count');
        ns.noThis && count === 5 && ns.count === 5 && ns.counter.count === 5 &&
            old.value === 4 && current.value === 5 &&
            current.writable && current.enumerable && !current.configurable &&
            !Reflect.set(ns, 'count', 100) &&
            !Reflect.deleteProperty(ns, 'count') &&
            Object.getPrototypeOf(ns) === null &&
            Object.getPrototypeOf(ns.meta) === null && ns.meta === ns.metaAgain() &&
            Reflect.ownKeys(ns.meta).length === 0 &&
            Object.getOwnPropertyNames(ns).join(',') === 'count,counter,increment,meta,metaAgain,noThis';
    ",
        )
        .unwrap();
    assert!(matches!(result, baby_js::Value::Bool(true)));
}

#[test]
fn host_module_meta_urls_follow_canonical_identity_and_realm_instances() {
    use std::{cell::RefCell, rc::Rc};

    use baby_js::{Context, Value, module::ModuleRequest};

    let load = |_: Option<&str>, request: &ModuleRequest| {
        let id = match String::from_utf16(&request.specifier).unwrap().as_str() {
            "./child.js" => "file:///app/child.js",
            "./empty.js" => "file:///app/empty.js",
            specifier => panic!("unexpected dependency {specifier:?}"),
        };
        Ok(js(id, "export const meta = import.meta;"))
    };
    let graph = ModuleGraph::link(
        js(
            "file:///app/main.js",
            "
            export {meta as child} from './child.js';
            export {meta as empty} from './empty.js';
            export const meta = import.meta;
            export function readMeta() { return import.meta; }
            ",
        ),
        |referrer, request| load(Some(referrer), request),
    )
    .unwrap();

    let mut context = Context::new();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let callback_seen = seen.clone();
    context.set_module_meta_url(move |id| {
        callback_seen.borrow_mut().push(id.to_owned());
        (!id.ends_with("/empty.js")).then(|| format!("{id}?source=host"))
    });
    context.set_module_loader(load);
    let namespace = context.evaluate_module(&graph).unwrap();
    context.set_global("ns", namespace);
    assert!(matches!(
        context.eval_ecmascript(
            "
            const desc = Object.getOwnPropertyDescriptor(ns.meta, 'url');
            Object.getPrototypeOf(ns.meta) === null && ns.readMeta() === ns.meta &&
                desc.value === 'file:///app/main.js?source=host' &&
                desc.enumerable && desc.writable && desc.configurable &&
                ns.child.url === 'file:///app/child.js?source=host' &&
                Reflect.ownKeys(ns.empty).length === 0;
            "
        ),
        Ok(Value::Bool(true))
    ));
    let realm = context
        .create_host_realm()
        .unwrap_or_else(|_| panic!("failed to create host realm"));
    context.set_global("foreignRealm", realm);
    context
        .eval_ecmascript(
            r#"
            delete ns.child.url;
            let imported;
            import('./child.js').then(module => { imported = module.meta; });
            foreignRealm.evalScript(
                "import('./child.js').then(module => { globalThis.loaded = module.meta; });"
            );
            "#,
        )
        .unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        context.eval_ecmascript(
            "
            imported === ns.child && !Object.hasOwn(imported, 'url') &&
                foreignRealm.global.loaded !== imported &&
                foreignRealm.global.loaded.url === 'file:///app/child.js?source=host';
            "
        ),
        Ok(Value::Bool(true))
    ));
    let mut seen = seen.borrow_mut();
    seen.sort_unstable();
    assert_eq!(
        &*seen,
        &[
            "file:///app/child.js",
            "file:///app/child.js",
            "file:///app/empty.js",
            "file:///app/main.js",
        ]
    );
}

#[test]
fn cyclic_imports_observe_the_temporal_dead_zone() {
    let graph = ModuleGraph::link(
        js("entry", "import 'reader'; export let ready = 1;"),
        |_, request| {
            if request.specifier.iter().copied().eq("entry".encode_utf16()) {
                Ok(js("entry", ""))
            } else {
                Ok(js("reader", "import { ready } from 'entry'; ready;"))
            }
        },
    )
    .unwrap();
    let result = baby_js::Context::new().evaluate_module(&graph);
    assert!(matches!(
        result,
        Err(baby_js::EvalError::Exception(ref error)) if error.to_string().starts_with("ReferenceError:")
    ));
}

#[test]
fn module_jobs_wait_for_async_dependencies_and_allow_independent_siblings() {
    use baby_js::{Context, Value};
    let graph = ModuleGraph::link(
        js(
            "entry",
            "import { value } from 'waiter';
                     import 'sibling';
                     log.push('entry');
                     export const seen = value;",
        ),
        |_, request| match String::from_utf16(&request.specifier).unwrap().as_str() {
            "waiter" => Ok(js(
                "waiter",
                "log.push('before'); export const value = await gate; log.push('after');",
            )),
            "sibling" => Ok(js("sibling", "log.push('sibling');")),
            _ => unreachable!(),
        },
    )
    .unwrap();
    let mut context = Context::new();
    context
        .eval_ecmascript(
            "let log = []; let release; let gate = new Promise(resolve => { release = resolve; });",
        )
        .unwrap();
    let evaluation = context.evaluate_module_async(&graph).unwrap();
    assert!(evaluation.completion.result().is_none());
    assert_eq!(
        context
            .eval_ecmascript("log.join(',')")
            .unwrap()
            .to_string(),
        "before,sibling"
    );
    context.eval_ecmascript("release(42);").unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        evaluation.completion.result(),
        Some(Ok(Value::Undefined))
    ));
    let Value::Object(namespace) = evaluation.namespace else {
        panic!("expected module namespace")
    };
    assert!(matches!(namespace.get("seen"), Some(Value::Number(42.0))));
    assert_eq!(
        context
            .eval_ecmascript("log.join(',')")
            .unwrap()
            .to_string(),
        "before,sibling,after,entry"
    );
}

#[test]
fn async_cycle_rejection_prevents_an_outside_importer_from_running() {
    use baby_js::{Context, Value};
    let graph = ModuleGraph::link(
        js("entry", "import 'first'; observed = 'entry';"),
        |_, request| match String::from_utf16(&request.specifier).unwrap().as_str() {
            "first" => Ok(js("first", "import 'second'; observed = 'first';")),
            "second" => Ok(js(
                "second",
                "import 'first'; await Promise.reject('blocked');",
            )),
            _ => unreachable!(),
        },
    )
    .unwrap();
    let mut context = Context::new();
    context.eval_ecmascript("let observed = 'none';").unwrap();
    let evaluation = context.evaluate_module_async(&graph).unwrap();
    context.run_jobs(100).unwrap();
    assert!(
        matches!(evaluation.completion.result(), Some(Err(Value::String(reason))) if &*reason == "blocked")
    );
    assert_eq!(
        context.eval_ecmascript("observed").unwrap().to_string(),
        "none"
    );
}

#[test]
fn dynamic_import_shares_pending_static_module_and_namespace() {
    use baby_js::{Context, Value, Vm};
    let mut context = Context::new();
    context.eval_ecmascript(
        "let runs = 0; let release; const gate = new Promise(resolve => { release = resolve; });",
    ).unwrap();
    let source = "runs++; export const value = await gate;";
    context.set_module_loader(move |referrer, request| {
        assert!(matches!(referrer, None | Some("entry") | Some("slow")));
        assert!(request.specifier.iter().copied().eq("slow".encode_utf16()));
        Ok(js("slow", source))
    });
    let graph = ModuleGraph::link(
        js("entry", "import * as slow from 'slow'; export { slow };"),
        |_, _| Ok(js("slow", source)),
    )
    .unwrap();
    let evaluation = context.evaluate_module_async(&graph).unwrap();
    let Value::Promise(imported) = context.eval_ecmascript("import('slow')").unwrap() else {
        panic!("expected import promise")
    };
    context.run_jobs(100).unwrap();
    assert!(imported.result().is_none());
    context.eval_ecmascript("release(27);").unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        evaluation.completion.result(),
        Some(Ok(Value::Undefined))
    ));
    let Value::Object(entry) = evaluation.namespace else {
        panic!("expected entry namespace")
    };
    let imported = imported.result().unwrap().unwrap();
    assert!(Context::strict_eq(&entry.get("slow").unwrap(), &imported));
    assert!(matches!(
        context.eval_ecmascript("runs"),
        Ok(Value::Number(1.0))
    ));
}

#[test]
fn dynamic_import_top_level_await_resumes_in_the_module_realm() {
    use baby_js::{Context, Value};

    let mut context = Context::new();
    let foreign = context
        .create_host_realm()
        .unwrap_or_else(|_| panic!("failed to create host realm"));
    context.set_global("foreignRealm", foreign);
    context.set_module_loader(|referrer, request| {
        assert_eq!(referrer, Some("entry"));
        assert_eq!(
            String::from_utf16(&request.specifier).unwrap(),
            "dependency"
        );
        Ok(js(
            "dependency",
            r#"
            const expectedGlobal = globalThis;
            const foreign = foreignRealm.global;
            const gate = foreign.eval('new Promise(resolve => { globalThis.release = resolve; })');
            Promise.resolve().then(() => foreign.release('ready'));
            export const value = await gate;
            if (globalThis !== expectedGlobal) throw new Error('wrong module realm');
            "#,
        ))
    });
    let graph = ModuleGraph::link(
        js(
            "entry",
            "export const loaded = (await import('dependency')).value;",
        ),
        |_, _| unreachable!("entry has no static imports"),
    )
    .unwrap();
    let evaluation = context.evaluate_module_async(&graph).unwrap();
    assert!(evaluation.completion.result().is_none());
    context.run_jobs(100).unwrap();
    assert!(matches!(
        evaluation.completion.result(),
        Some(Ok(Value::Undefined))
    ));
    let Value::Object(namespace) = evaluation.namespace else {
        panic!("expected module namespace");
    };
    assert!(matches!(namespace.get("loaded"), Some(Value::String(value)) if &*value == "ready"));
}

#[test]
fn generated_functions_and_eval_use_their_module_referrer() {
    use baby_js::{Context, Value};

    let mut context = Context::new();
    context.set_module_loader(|referrer, request| {
        assert_eq!(referrer, Some("nested/loader.js"));
        assert_eq!(
            String::from_utf16(&request.specifier).unwrap(),
            "./target.js"
        );
        Ok(js("nested/target.js", "export const origin = 'nested';"))
    });
    context.set_script_module_referrer("entry.js");
    let graph = ModuleGraph::link(
        js(
            "entry.js",
            r#"
            import { generated, direct, indirect, resumed, generator } from './nested/loader.js';
            const [generatedBinding, generatedImport] = generated();
            const [directBinding, directImport] = direct();
            const [indirectBinding, indirectImport] = indirect();
            const iterator = generator();
            iterator.next();
            const results = await Promise.all([
                generatedImport, directImport, indirectImport, resumed(), iterator.next().value
            ]);
            export const report = [generatedBinding, directBinding, indirectBinding,
                                    ...results.map(result => result.origin)].join(',');
            "#,
        ),
        |_, request| {
            assert_eq!(String::from_utf16(&request.specifier).unwrap(), "./nested/loader.js");
            Ok(js(
                "nested/loader.js",
                r#"
                const local = 1;
                export const generated = new Function('return [typeof local, import("./target.js")]');
                export const direct = () => eval('[typeof local, import("./target.js")]');
                export const indirect = () => (0, eval)('[typeof local, import("./target.js")]');
                export async function resumed() {
                    await 0;
                    return Function('return import("./target.js")')();
                }
                export function* generator() {
                    yield;
                    return Function('return import("./target.js")')();
                }
                "#,
            ))
        },
    )
    .unwrap();
    let evaluation = context.evaluate_module_async(&graph).unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        evaluation.completion.result(),
        Some(Ok(Value::Undefined))
    ));
    let Value::Object(namespace) = evaluation.namespace else {
        panic!("expected module namespace");
    };
    assert!(matches!(
        namespace.get("report"),
        Some(Value::String(value)) if &*value == "undefined,number,undefined,nested,nested,nested,nested,nested"
    ));
}

#[test]
fn dynamic_import_options_preserve_utf16_and_reject_coercion_errors() {
    use baby_js::{Context, Value};
    let mut context = Context::new();
    context.set_module_loader(|_, request| {
        assert_eq!(request.specifier, [0xd800]);
        assert_eq!(request.attributes, [(vec![0xdc00], vec![0xd800])]);
        Ok(js("exact", "export default 42;"))
    });
    let Value::Promise(imported) = context
        .eval_ecmascript(r#"import("\uD800", { with: { ["\uDC00"]: "\uD800" } })"#)
        .unwrap()
    else {
        panic!("expected import promise")
    };
    context.run_jobs(100).unwrap();
    let Ok(Value::Object(namespace)) = imported.result().unwrap() else {
        panic!("expected namespace")
    };
    assert!(matches!(
        namespace.get("default"),
        Some(Value::Number(42.0))
    ));
    let Value::Promise(rejected) = context.eval_ecmascript("import(Symbol())").unwrap() else {
        panic!("expected rejected import promise")
    };
    assert!(
        matches!(rejected.result(), Some(Err(reason)) if reason.to_string().starts_with("TypeError:"))
    );
}

#[test]
fn source_imports_share_a_branded_host_payload_across_static_and_dynamic_paths() {
    use baby_js::module::ModuleSourceData;
    use baby_js::{Context, Value, Vm};
    fn source() -> ModuleSource {
        ModuleSource {
            id: "blob".into(),
            contents: ModuleContents::Source(ModuleSourceData {
                class_name: "EmbeddedModule".into(),
                bytes: (&[1, 2, 3][..]).into(),
            }),
        }
    }
    let graph = ModuleGraph::link(
        js(
            "root",
            "import source data from 'payload'; export { data };",
        ),
        |_, request| {
            assert_eq!(request.phase, ModulePhase::Source);
            Ok(source())
        },
    )
    .unwrap();
    let mut context = Context::new();
    context.set_module_loader(|_, request| {
        assert_eq!(request.phase, ModulePhase::Source);
        Ok(source())
    });
    let Value::Object(namespace) = context.evaluate_module(&graph).unwrap() else {
        panic!("expected namespace")
    };
    let exported = namespace.get("data").unwrap();
    let Value::Object(source) = &exported else {
        panic!("expected module-source value")
    };
    assert_eq!(&*source.module_source_data().unwrap().bytes, &[1, 2, 3]);

    let constructor = context.abstract_module_source_constructor();
    context.set_global("Abstract", constructor);
    context.set_global("exported", exported.clone());
    assert!(matches!(
        context.eval_ecmascript("exported instanceof Abstract && Object.prototype.toString.call(exported) === '[object EmbeddedModule]'"),
        Ok(Value::Bool(true))
    ));
    let Value::Promise(imported) = context.eval_ecmascript("import.source('payload')").unwrap()
    else {
        panic!("expected source import promise")
    };
    context.run_jobs(100).unwrap();
    assert!(Context::strict_eq(
        &exported,
        &imported.result().unwrap().unwrap()
    ));
}

#[test]
fn deferred_namespace_observes_property_triggers_and_runs_once() {
    use baby_js::{Context, Value};
    let graph = ModuleGraph::link(
        js(
            "root",
            "import defer * as delayed from 'leaf'; export { delayed };",
        ),
        |_, request| {
            assert_eq!(request.phase, ModulePhase::Defer);
            Ok(js(
                "leaf",
                "runs++; export const value = 7; export function then() {}",
            ))
        },
    )
    .unwrap();
    let mut context = Context::new();
    context.eval_ecmascript("let runs = 0;").unwrap();
    let Value::Object(namespace) = context.evaluate_module(&graph).unwrap() else {
        panic!("expected namespace");
    };
    context.set_global("delayed", namespace.get("delayed").unwrap());
    assert!(matches!(
        context.eval_ecmascript(
            "
        const dormant = Object.getPrototypeOf(delayed) === null &&
            delayed[Symbol.toStringTag] === 'Deferred Module' &&
            delayed.then === undefined && !Reflect.set(delayed, 'value', 1) && runs === 0;
        const absent = !Reflect.has(Object.create(delayed), 'absent');
        dormant && absent && delayed.value === 7 && runs === 1 &&
            Object.getOwnPropertyNames(delayed).join(',') === 'value';
    "
        ),
        Ok(Value::Bool(true))
    ));
}

#[test]
fn deferred_import_eagerly_waits_for_async_transitive_dependency() {
    use baby_js::{Context, Value};
    let graph = ModuleGraph::link(
        js(
            "root",
            "import defer * as delayed from 'leaf'; log.push('root'); export { delayed };",
        ),
        |_, request| match String::from_utf16(&request.specifier).unwrap().as_str() {
            "leaf" => Ok(js(
                "leaf",
                "import { value } from 'gate'; log.push('leaf'); export { value };",
            )),
            "gate" => Ok(js(
                "gate",
                "log.push('before'); export const value = await pause; log.push('after');",
            )),
            _ => unreachable!(),
        },
    )
    .unwrap();
    let mut context = Context::new();
    context.eval_ecmascript("let log = []; let release; let pause = new Promise(resolve => { release = resolve; });").unwrap();
    let result = context.evaluate_module_async(&graph).unwrap();
    assert!(result.completion.result().is_none());
    assert_eq!(
        context
            .eval_ecmascript("log.join(',')")
            .unwrap()
            .to_string(),
        "before"
    );
    context.eval_ecmascript("release(8);").unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(result.completion.result(), Some(Ok(_))));
    assert_eq!(
        context
            .eval_ecmascript("log.join(',')")
            .unwrap()
            .to_string(),
        "before,after,root"
    );
    let Value::Object(namespace) = result.namespace else {
        panic!("expected namespace");
    };
    context.set_global("delayed", namespace.get("delayed").unwrap());
    assert!(matches!(
        context.eval_ecmascript("delayed.value"),
        Ok(Value::Number(8.0))
    ));
    assert_eq!(
        context
            .eval_ecmascript("log.join(',')")
            .unwrap()
            .to_string(),
        "before,after,root,leaf"
    );
}

#[test]
fn awaited_class_heritage_and_keys_keep_class_scope_and_source_order() {
    use baby_js::{Context, Value};
    let graph = ModuleGraph::link(
        js(
            "entry",
            "
            export default class extends (log.push('heritage'), await parent) {
                [ (log.push('first'), await key) ]() { return super.value; }
                static [ (log.push('second'), 'label') ] = (log.push('init'), this.name);
            }
        ",
        ),
        |_, _| unreachable!(),
    )
    .unwrap();
    let mut context = Context::new();
    context
        .eval_ecmascript(
            "
        let log = []; let releaseParent; let releaseKey;
        const parent = new Promise(r => { releaseParent = r; });
        const key = new Promise(r => { releaseKey = r; });
        class Base { get value() { return 42; } }
    ",
        )
        .unwrap();

    let result = context.evaluate_module_async(&graph).unwrap();
    assert_eq!(
        context
            .eval_ecmascript("log.join(',')")
            .unwrap()
            .to_string(),
        "heritage"
    );
    context.eval_ecmascript("releaseParent(Base);").unwrap();
    context.run_jobs(100).unwrap();
    assert_eq!(
        context
            .eval_ecmascript("log.join(',')")
            .unwrap()
            .to_string(),
        "heritage,first"
    );
    assert!(result.completion.result().is_none());
    context.eval_ecmascript("releaseKey('method');").unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        result.completion.result(),
        Some(Ok(Value::Undefined))
    ));
    let Value::Object(namespace) = result.namespace else {
        panic!("expected namespace")
    };
    context.set_global("Derived", namespace.get("default").unwrap());
    assert!(matches!(
        context.eval_ecmascript(
            "Derived.name === 'default' && Derived.label === 'default' &&
          new Derived().method() === 42 && log.join(',') === 'heritage,first,second,init'"
        ),
        Ok(Value::Bool(true))
    ));
}

#[test]
fn suspended_binding_defaults_preserve_property_order_and_close_iterators() {
    use baby_js::{Context, Value};
    let graph = ModuleGraph::link(
        js(
            "entry",
            "
            export var { [await Promise.resolve('named')]: a = await Promise.resolve(7), ...rest } =
                await Promise.resolve({ get named() { log.push('get'); }, other: 4 });
            try {
                var [[b = await Promise.reject('rejected')]] = outer;
            } catch (error) {
                log.push(error);
            }
        ",
        ),
        |_, _| unreachable!(),
    )
    .unwrap();
    let mut context = Context::new();
    context
        .eval_ecmascript(
            "
        let log = [];
        const inner = {
            [Symbol.iterator]() { return this; },
            next() { return { done: false, value: undefined }; },
            return() { log.push('inner'); return {}; },
        };
        const outer = {
            [Symbol.iterator]() { return this; },
            next() { return { done: false, value: inner }; },
            return() { log.push('outer'); return {}; },
        };
    ",
        )
        .unwrap();
    let evaluation = context.evaluate_module_async(&graph).unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        evaluation.completion.result(),
        Some(Ok(Value::Undefined))
    ));
    let Value::Object(namespace) = evaluation.namespace else {
        panic!("expected module namespace");
    };
    assert!(matches!(namespace.get("a"), Some(Value::Number(7.0))));
    let Some(Value::Object(rest)) = namespace.get("rest") else {
        panic!("expected rest object");
    };
    assert!(rest.get("named").is_none());
    assert!(matches!(rest.get("other"), Some(Value::Number(4.0))));
    assert_eq!(
        context
            .eval_ecmascript("log.join(',')")
            .unwrap()
            .to_string(),
        "get,inner,outer,rejected"
    );
}

#[test]
fn synchronous_import_failure_keeps_prior_async_work_and_leaves_later_modules_linked() {
    use baby_js::{Context, Value};

    let mut context = Context::new();
    context.set_module_loader(|_, request| {
        let id = String::from_utf16(&request.specifier).unwrap();
        let body = match id.as_str() {
            "main" => "import 'sibling'; import 'failure'; import 'later';",
            "sibling" => "import 'gate'; log.push('sibling'); export const ready = true;",
            "gate" => "log.push('gate'); await gatePromise; log.push('gate resumed');",
            "failure" => "log.push('failure'); throw reason;",
            "later" => "import 'later effect'; import 'failure';",
            "later effect" => "log.push('later effect');",
            _ => panic!("unexpected dependency {id:?}"),
        };
        Ok(js(&id, body))
    });

    context
        .eval_ecmascript(
            "
            let log = [], release, firstError;
            const reason = new Error('failed');
            const gatePromise = new Promise(resolve => { release = resolve; });
            import('main').catch(error => { firstError = error; });
            ",
        )
        .unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        context.eval_ecmascript("firstError === reason && log.join(',') === 'gate,failure'"),
        Ok(Value::Bool(true))
    ));

    context.eval_ecmascript("release();").unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        context.eval_ecmascript("log.join(',') === 'gate,failure,gate resumed,sibling'"),
        Ok(Value::Bool(true))
    ));

    context
        .eval_ecmascript(
            "
            let ready, laterError;
            import('sibling').then(ns => { ready = ns.ready; });
            import('later').catch(error => { laterError = error; });
            ",
        )
        .unwrap();
    context.run_jobs(100).unwrap();
    assert!(matches!(
        context.eval_ecmascript(
            "ready === true && laterError === reason &&
             log.join(',') === 'gate,failure,gate resumed,sibling,later effect'"
        ),
        Ok(Value::Bool(true))
    ));
}
