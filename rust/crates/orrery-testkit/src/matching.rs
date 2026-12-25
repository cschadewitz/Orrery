use orrery_base::Json;
use orrery_js::json::to_value;
use serde::Serialize;

/// Whether `actual` has everything `expected` names, as `toMatchObject` checks it: an object may have
/// more fields, a list has the same number of items.
fn includes(actual: &Json, expected: &Json) -> bool {
    match (actual, expected) {
        (Json::Object(actual), Json::Object(expected)) => expected
            .iter()
            .all(|(name, value)| actual.get(name).is_some_and(|actual| includes(actual, value))),
        (Json::Array(actual), Json::Array(expected)) => {
            actual.len() == expected.len() && actual.iter().zip(expected).all(|(a, b)| includes(a, b))
        }
        _ => actual == expected,
    }
}

/// `expect(actual).toMatchObject(expected)`.
#[track_caller]
pub fn assert_includes(actual: &impl Serialize, expected: Json) {
    let actual = to_value(actual);
    assert!(
        includes(&actual, &expected),
        "expected {actual:#}\nto have {expected:#}"
    );
}
