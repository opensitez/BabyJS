use baby_js::{Context, Value, regex::Regex};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn group_objects_preserve_source_order_and_distinguish_unmatched() {
    check(
        r#"
        const pattern = /\k<later>(?<first>a)(?<later>b)?/d;
        const result = pattern.exec('ab');
        const unmatched = pattern.exec('a');
        const keys = Object.keys(result.groups);
        const group = Object.getOwnPropertyDescriptor(unmatched.groups, 'later');
        result.groups.first === 'a' && result.groups.later === 'b' &&
          keys.length === 2 && keys[0] === 'first' && keys[1] === 'later' &&
          Object.getPrototypeOf(result.groups) === null &&
          Object.getPrototypeOf(result.indices.groups) === null &&
          result.indices.groups.first === result.indices[1] &&
          result.indices.groups.later === result.indices[2] &&
          unmatched.groups.later === undefined && unmatched.indices.groups.later === undefined &&
          group.value === undefined && group.writable && group.enumerable && group.configurable &&
          /(?<__proto__>a)/.exec('a').groups.__proto__ === 'a' &&
          /(a)/d.exec('a').indices.groups === undefined;
    "#,
    );
}

#[test]
fn duplicate_names_use_the_participating_slot_after_backtracking() {
    check(
        r#"
        const pattern = /^(?:(?<y>a)(?<x>a)|(?<x>b)(?<y>c))\k<x>\k<y>$/d;
        const aa = pattern.exec('aaaa');
        const bc = pattern.exec('bcbc');
        const keys = Object.keys(bc.groups);
        aa.groups.x === 'a' && aa.groups.y === 'a' &&
          bc.groups.x === 'b' && bc.groups.y === 'c' &&
          keys[0] === 'y' && keys[1] === 'x' &&
          bc.indices.groups.x === bc.indices[3] &&
          !pattern.test('bccb') &&
          /^(?:(?<x>a)|(?<x>b))+\k<x>$/.exec('abb').groups.x === 'b' &&
          /^(?:(?<x>a)(?<maybe>b)?)+\k<maybe>$/.exec('aba').groups.maybe === undefined;
    "#,
    );
}

#[test]
fn named_references_use_canonical_labels_and_exact_utf16_matches() {
    check(
        r#"
        const lone = '\uD800';
        const exact = /(?<\u0061>.)\k<a>/dv.exec(lone + lone);
        const astral = /(?<𐐀>😀)\k<\uD801\uDC00>/u.exec('😀😀');
        const legacy = /(?<𐐀>a)\k<𐐀>/.exec('aa');
        exact.groups.a === lone && exact.indices.groups.a[1] === 1 &&
          astral.groups.𐐀 === '😀' && legacy.groups.𐐀 === 'a' &&
          /^(?<n>\k<n>b)\k<n>$/.test('bb') &&
          /^\k<x>$/.test('k<x>') && /^[\k]$/.test('k');
    "#,
    );
}

#[test]
fn direct_matcher_reports_named_slots_and_rejects_invalid_declarations() {
    fn compile(source: &str) -> Result<Regex, String> {
        Regex::new_utf16(&source.encode_utf16().collect::<Vec<_>>(), "u")
    }
    let pattern = compile(r"\k<second>(?<first>a)(?<second>b)|(?<first>c)").unwrap();
    assert_eq!(
        pattern.named_captures().collect::<Vec<_>>(),
        vec![("first", &[1, 3][..]), ("second", &[2][..])]
    );
    assert!(compile("(?<x>a)(?<x>b)").is_err());
    assert!(compile(r"(?<x>a)\k<y>").is_err());
}
