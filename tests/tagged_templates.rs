use std::rc::Rc;

use baby_js::{
    Context, Expr, Script, SourceKind, Stmt, Value, compile, compile_ecmascript_with_utf16_literals,
};

#[test]
fn tags_keep_cooked_raw_and_substitutions_separate() {
    let source = "obj.tag\n`a\\n${1}b\\u{${2}c\\0`";
    let parsed = compile(source, SourceKind::Script, None).unwrap();
    let [
        Stmt::Expr(Expr::TaggedTemplate {
            tag,
            segments,
            expressions,
        }),
    ] = parsed.as_slice()
    else {
        panic!("expected one tagged expression");
    };
    assert!(matches!(tag.as_ref(), Expr::Member(_, name) if &**name == "tag"));
    assert_eq!(segments.len(), 3);
    assert_eq!(segments[0].cooked.as_deref(), Some("a\n"));
    assert_eq!(segments[0].raw.as_ref(), "a\\n");
    assert_eq!(segments[1].cooked, None);
    assert_eq!(segments[1].raw.as_ref(), "b\\u{");
    assert_eq!(segments[2].cooked.as_deref(), Some("c\0"));
    assert_eq!(segments[2].raw.as_ref(), "c\\0");
    assert!(matches!(
        expressions.as_slice(),
        [Expr::Num(1.0), Expr::Num(2.0)]
    ));
}

#[test]
fn line_terminators_and_continuations_are_normalized_in_raw_and_cooked_text() {
    let parsed = compile("tag`a\r\nb\\\r\nc\rd\\\u{2028}e`", SourceKind::Script, None).unwrap();
    let [Stmt::Expr(Expr::TaggedTemplate { segments, .. })] = parsed.as_slice() else {
        panic!("expected one tagged expression");
    };
    assert_eq!(segments[0].cooked.as_deref(), Some("a\nbc\nde"));
    assert_eq!(segments[0].raw.as_ref(), "a\nb\\\nc\nd\\\u{2028}e");
}

#[test]
fn tag_placement_follows_member_call_and_optional_chain_rules() {
    for source in [
        "f()`x`.p",
        "f`x``y`",
        "new F`x`(0)",
        "new F()`x`",
        "(x?.f)`x`",
        "x?.f(`x`)",
        "tag`outer ${tag`inner ${1}`}`",
        "class A extends B { method() { return super.f`x`; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "x?.f`x`",
        "x?.f()\n`x`",
        "x?.`x`",
        "new x?.f`x`",
        "tag`x` = 3",
        "tag`x`++",
        "tag`x${}`",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn malformed_escapes_are_early_errors_only_without_a_tag() {
    for contents in [
        r"\00",
        r"\8",
        r"\x0",
        r"\u000",
        r"\u{",
        r"\u{}",
        r"\u{110000}",
    ] {
        let untagged = format!("`{contents}`");
        assert!(
            compile(&untagged, SourceKind::Script, None).is_err(),
            "{untagged}"
        );
        let tagged = format!("tag`{contents}`");
        let ast = compile(&tagged, SourceKind::Script, None).unwrap();
        let [Stmt::Expr(Expr::TaggedTemplate { segments, .. })] = ast.as_slice() else {
            panic!("expected one tagged expression");
        };
        assert_eq!(segments[0].cooked, None);
        assert_eq!(&*segments[0].raw, contents);
    }
}

#[test]
fn cooked_chunks_preserve_exact_utf16_in_the_ast_and_ordinary_execution() {
    let (body, _) =
        compile_ecmascript_with_utf16_literals(r"`\uD800${'x'}\uDC00`", SourceKind::Script, None)
            .unwrap();
    let [Stmt::Expr(Expr::TplUtf16(chunks, _))] = body.as_slice() else {
        panic!("expected exact template chunks: {body:?}");
    };
    assert_eq!(chunks[0].cooked_utf16.as_deref(), Some(&[0xd800][..]));
    assert_eq!(chunks[1].cooked_utf16.as_deref(), Some(&[0xdc00][..]));

    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        let hint;
        const substitution = {
            [Symbol.toPrimitive](value) { hint = value; return '\uDC00'; }
        };
        const paired = `\uD800${substitution}`;
        const isolated = `a${'\uD801'}b\uDC00`;
        paired === '𐀀' && hint === 'string' &&
          isolated === 'a\uD801b\uDC00' && isolated[1] === '\uD801';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    let compatible = context.eval(r"`\uD800`").unwrap();
    assert!(matches!(compatible, Value::Utf16String(units) if units.as_ref() == [0xd800]));
}

#[test]
fn tagged_templates_use_frozen_cooked_and_raw_arrays_and_the_tag_receiver() {
    let result = Context::new().eval_ecmascript(
        r#"
        let log = '';
        const obj = {
            get tag() {
                log += 'g';
                return function(chars, value) {
                    log += 't';
                    return [this, chars, value];
                };
            }
        };
        const out = (obj?.tag)`a\uD800${(log += 's', 42)}\uX`;
        const cooked = out[1];
        const desc = Object.getOwnPropertyDescriptor(cooked, 'raw');
        log === 'gst' && out[0] === obj && out[2] === 42 &&
          Array.isArray(cooked) && Array.isArray(cooked.raw) &&
          Object.isFrozen(cooked) && Object.isFrozen(cooked.raw) &&
          Object.hasOwn(cooked, 1) &&
          cooked[0] === 'a\uD800' && cooked[1] === undefined &&
          cooked.raw[0] === 'a\\uD800' && cooked.raw[1] === '\\uX' &&
          desc.value === cooked.raw && !desc.enumerable && !desc.writable && !desc.configurable;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn template_arrays_are_cached_by_site_and_substitutions_are_always_evaluated() {
    let result = Context::new().eval_ecmascript(
        r#"
        const tag = (text, value) => [text, value];
        let ticks = 0;
        function same() { return tag`x${++ticks}y`; }
        const first = same();
        const second = same();
        const other = tag`x${++ticks}y`;
        first[0] === second[0] && first[0].raw === second[0].raw &&
          first[0] !== other[0] && first[1] === 1 && second[1] === 2 && other[1] === 3;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn a_shared_compiled_template_has_distinct_objects_in_distinct_realms() {
    let script = Script::parse("(text => text)`x`").unwrap();
    let mut first_context = Context::new();
    let mut second_context = Context::new();
    let Value::Array(first) = first_context.run(&script).unwrap() else {
        panic!("expected a template array");
    };
    let Value::Array(repeated) = first_context.run(&script).unwrap() else {
        panic!("expected the cached template array");
    };
    let Value::Array(second) = second_context.run(&script).unwrap() else {
        panic!("expected another realm's template array");
    };
    assert!(Rc::ptr_eq(&first, &repeated));
    assert!(!Rc::ptr_eq(&first, &second));
}

#[test]
fn exact_untagged_and_tagged_templates_resume_after_yield() {
    let result = Context::new().eval_ecmascript(
        r#"
        const obj = {
            tag(cooked, value) {
                return this === obj && cooked[0] === '\uD800' &&
                       cooked[1] === undefined && value === 7;
            }
        };
        function* tagged() { return obj.tag`\uD800${yield 'tagged'}\xG`; }
        function* untagged() { return `\uD800${yield 'untagged'}!`; }
        const t = tagged();
        const u = untagged();
        t.next().value === 'tagged' && t.next(7).value === true &&
          u.next().value === 'untagged' && u.next('\uDC00').value === '𐀀!';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn strict_tail_tags_do_not_grow_the_stack_and_keep_member_receivers() {
    let mut context = Context::new();
    let result = context.eval(
        "'use strict';
        function target() { return direct; }
        function direct(_, n = 0) {
            if (n === 0) return 7;
            return target()`${n - 1}`;
        }
        const owner = {
            recurse(_, n) {
                if (n === 0) return this === owner;
                return this.recurse`${n - 1}`;
            }
        };
        direct(null, 20000) === 7 && owner.recurse(null, 20000);",
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn tail_tag_prepares_the_receiver_and_left_to_right_substitutions_before_transfer() {
    let mut context = Context::new();
    let result = context.eval(
        "'use strict';
        let order = '';
        function finish(_, first, second) {
            return this === owner && first === 3 && second === 7 && order === 'kgab';
        }
        const owner = { get tag() { order += 'g'; return finish; } };
        function key() { order += 'k'; return 'tag'; }
        function run() { return owner[key()]`${(order += 'a', 3)}${(order += 'b', 7)}`; }
        run();",
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn return_tag_preserves_catch_finally_disposal_and_iterator_close_order() {
    let mut context = Context::new();
    let result = context.eval(
        "'use strict';
        let order = '';
        function broken() { throw 'tag'; }
        function tag() { order += 't'; return 1; }
        function capture() { try { return broken``; } catch (reason) { return reason; } }
        function throughFinally() { try { return tag``; } finally { order += 'f'; } }
        function throughUsing() {
            using resource = { [Symbol.dispose]() { order += 'u'; } };
            return tag``;
        }
        function* source() { try { yield 1; } finally { order += 'i'; } }
        function throughIterator() {
            for (const item of source()) { return tag``; }
        }
        capture() === 'tag' && throughFinally() === 1 && throughUsing() === 1 &&
          throughIterator() === 1 && order === 'tftuti';",
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn tagged_await_uses_the_receiver_and_tag_selected_before_suspending() {
    let mut context = Context::new();
    let result = context
        .eval(
            "'use strict';
        let order = '';
        let resolve;
        const gate = new Promise(done => { resolve = done; });
        function chosen(_, first, second, last) {
            order += 't';
            return this === owner && first === 3 && second === 4 && last === 7 && order === 'gambt';
        }
        const owner = { get tag() { order += 'g'; return chosen; } };
        async function run() {
            return owner.tag`${(order += 'a', 3)}${await gate}${(order += 'b', 7)}`;
        }
        const task = run();
        Object.defineProperty(owner, 'tag', { value: () => false });
        order += 'm';
        resolve(4);
        task;",
        )
        .unwrap();
    context.run_jobs(20).unwrap();
    let Value::Promise(result) = result else {
        panic!("expected Promise")
    };
    assert!(matches!(result.result(), Some(Ok(Value::Bool(true)))));
}

#[test]
fn profiler_counts_each_tail_activation_without_growing_the_stack() {
    let mut context = Context::new();
    context.start_call_graph_profile();
    context.eval("'use strict';\nfunction repeat(_, n) { if (n === 0) return; return repeat`${n - 1}`; }\nrepeat(null, 1000);").unwrap();
    let graph = context.stop_call_graph_profile();
    let entry = &graph.entries[1];
    assert!(
        matches!(&entry.target, baby_js::ProfileTarget::Function { name: Some(name), .. } if &**name == "repeat")
    );
    assert_eq!(entry.calls, 1001);
    assert_eq!(graph.edges.len(), 2);
    assert_eq!(graph.edges[1].caller, baby_js::ProfileCaller::Entry(0));
    assert_eq!(graph.edges[1].calls, 1001);
}

#[test]
fn strict_return_propagates_tail_position_through_selected_expression_paths() {
    for expression in [
        "true ? owner.recur`${n - 1}` : fail()",
        "false ? fail() : owner.recur`${n - 1}`",
        "true && owner.recur`${n - 1}`",
        "false || owner.recur`${n - 1}`",
        "null ?? owner.recur`${n - 1}`",
        "(steps++, owner.recur`${n - 1}`)",
        "false || (null ?? (steps++, true ? owner.recur`${n - 1}` : fail()))",
    ] {
        let source = format!(
            "'use strict';
             let steps = 0;
             function fail() {{ throw 'unselected'; }}
             const owner = {{
                 recur(_, n) {{
                     if (n === 0) return this === owner && steps === {expected};
                     return {expression};
                 }}
             }};
             owner.recur(null, 1000);",
            expected = if expression.contains("steps++") {
                1000
            } else {
                0
            }
        );
        let result = Context::new().eval(&source);
        assert!(
            matches!(result, Ok(Value::Bool(true))),
            "{expression}: {result:?}"
        );
    }
}

#[test]
fn earlier_operands_use_ordinary_calls_and_skipped_operands_remain_unevaluated() {
    let source = "'use strict';
        let order = '';
        function record(text, value) { order += text; return value; }
        function tag(parts, value) { return record(parts[0], value); }
        function fail() { throw 'unselected'; }
        function and() { return tag`a${true}` && tag`b${3}`; }
        function or() { return tag`c${true}` || tag`skipped${fail()}`; }
        function coalesce() { return tag`d${0}` ?? tag`skipped${fail()}`; }
        function comma() { return tag`e${0}`, tag`f${7}`; }
        function branch() {
            return tag`g${false}` ? tag`skipped${fail()}` : tag`h${9}`;
        }
        function andSkip() { return tag`i${false}` && tag`skipped${fail()}`; }
        and() === 3 && or() === true && coalesce() === 0 && comma() === 7 &&
          branch() === 9 && andSkip() === false && order === 'abcdefghi';";
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn bound_tail_tags_keep_prepend_order_and_the_original_receiver() {
    let result = Context::new().eval(
        "'use strict';
        const receiver = {};
        const ignored = {};
        function recur(first, second, _, n) {
            if (n === 0) return first === 'a' && second === 'b' && this === receiver;
            return bound`${n - 1}`;
        }
        const bound = recur.bind(receiver, 'a').bind(ignored, 'b');
        bound(null, 2500);",
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn bound_native_tag_falls_back_after_evaluating_substitutions_once() {
    let result = Context::new().eval(
        "'use strict';
        let evaluations = 0;
        const isArray = Array.isArray.bind(null);
        function run() { return isArray`3${(evaluations++, 2)}`; }
        run() && evaluations === 1;",
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
