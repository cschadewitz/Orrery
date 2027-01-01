use super::*;
use std::collections::BTreeMap;

#[test]
fn keeps_what_json_stringify_keeps() {
    let text = r#"{"b":1,"a":[1.5,true,null,"x\n\u0001\u007f\ud83d"],"10":0,"2":{},"é":"🎉"}"#;
    let value = parse(text).unwrap();
    assert_eq!(
        stringify(&value),
        "{\"2\":{},\"10\":0,\"b\":1,\"a\":[1.5,true,null,\"x\\n\\u0001\u{7f}\\ud83d\"],\"é\":\"🎉\"}"
    );
}
#[test]
fn indents_like_json_stringify() {
    let value = json!({ "a": [], "b": {}, "c": [1, { "d": 2 }] });
    assert_eq!(
        stringify_indent(&value, 2),
        "{\n  \"a\": [],\n  \"b\": {},\n  \"c\": [\n    1,\n    {\n      \"d\": 2\n    }\n  ]\n}"
    );
    let tabbed = stringify_indent_with(&json!({ "a": [1] }), "\t");
    assert_eq!(tabbed, "{\n\t\"a\": [\n\t\t1\n\t]\n}");
    let cut = stringify_indent_with(&json!([1]), "123456789abc");
    assert_eq!(cut, "[\n123456789a1\n]");
    assert_eq!(stringify_indent_with(&value, ""), stringify(&value));
}

#[test]
fn writes_numbers_as_javascript_does() {
    for (value, text) in [
        (1.0, "1"),
        (-0.0, "0"),
        (1e21, "1e+21"),
        (123456789012345680000.0, "123456789012345680000"),
        (1e-7, "1e-7"),
        (0.1, "0.1"),
        (f64::NAN, "null"),
        (9_007_199_254_740_993.0, "9007199254740992"),
    ] {
        assert_eq!(stringify(&value), text);
        assert_eq!(stringify(&number(value)), text);
    }
    assert_eq!(stringify(&u64::MAX), "18446744073709552000");
    assert_eq!(parse("1.0").unwrap(), json!(1));
    assert_eq!(parse("-0").unwrap(), json!(0));
    assert_eq!(parse("1e999").unwrap(), Value::Null);
    // Only the caller that must tell it from a `null` is told.
    assert_eq!(parse_finite(r#"[1e308,null]"#).unwrap(), json!([1e308, null]));
    let refused = parse_finite(r#"[{"a":-1e999}]"#).unwrap_err();
    assert_eq!(refused.message, "Number out of range in JSON");
}

#[test]
fn a_repeated_key_keeps_its_place_and_takes_the_last_value() {
    assert_eq!(stringify(&parse(r#"{"a":1,"b":2,"a":3}"#).unwrap()), r#"{"a":3,"b":2}"#);
}

#[test]
fn a_typed_map_puts_index_keys_first_too() {
    let map: Vec<(&str, i64)> = vec![("b", 1), ("7", 2), ("3", 3)];
    let map: indexmap::IndexMap<&str, i64> = map.into_iter().collect();
    assert_eq!(stringify(&map), r#"{"3":3,"7":2,"b":1}"#);
    assert_eq!(stringify_indent(&map, 1), "{\n \"3\": 3,\n \"7\": 2,\n \"b\": 1\n}");
    assert_eq!(
        stringify(&BTreeMap::from([(10, "x"), (9, "y")])),
        r#"{"9":"y","10":"x"}"#
    );
}

#[test]
fn values_json_cannot_hold_write_null() {
    let value = json!([Exotic::NaN.into_value(), { "at": Exotic::Instance("Date".to_owned()).into_value() }]);
    assert_eq!(stringify(&value), r#"[null,{"at":null}]"#);
    assert_eq!(Exotic::of(&value[1]["at"]), Some(Exotic::Instance("Date".to_owned())));
}

/// Text from outside can spell any key, so no spelling may be read as the stand-in for `undefined` and
/// its like, and none may be lost when it is written again.
#[test]
fn no_text_makes_a_value_json_cannot_hold() {
    for payload in ["undefined", "NaN", "#Date", "payload"] {
        for (key, written) in [
            (r"\ud800js", r"\ud800js"),
            ("\u{10f800}js", r"\ud800js"),
            (r"\ud800\udc00js", "\u{10000}js"),
            ("\u{10000}js", "\u{10000}js"),
        ] {
            let value = parse(&format!(r#"{{"opts":{{"{key}":"{payload}"}}}}"#)).unwrap();
            assert_eq!(Exotic::of(&value["opts"]), None, "{key}");
            let text = format!(r#"{{"opts":{{"{written}":"{payload}"}}}}"#);
            assert_eq!(stringify(&value), text);
            assert_eq!(parse(&text).unwrap(), value);
            let typed: BTreeMap<String, BTreeMap<String, String>> = from_value(value.clone()).unwrap();
            assert_eq!(stringify(&typed), text);
            assert_eq!(to_value(&typed), value);
        }
    }
}

#[test]
fn refuses_nesting_past_the_limit() {
    let deep = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    assert!(parse(&deep(MAX_DEPTH)).is_ok());
    assert!(parse(&deep(MAX_DEPTH + 1)).is_err());
    assert!(parse(&"[".repeat(1_000_000)).is_err());
}
