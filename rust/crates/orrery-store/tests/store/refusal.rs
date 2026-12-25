//! `rejects.toMatchObject({ code, details })`.

use std::fmt::Debug;

use orrery_base::{ErrorCode, Json, OrreryError, Result};

/// `result` failed with `code`, and its details hold at least `details`.
#[track_caller]
pub fn assert_refused<T: Debug>(result: Result<T>, code: ErrorCode, details: Json) -> OrreryError {
    let error = result.expect_err("a refusal");
    assert!(error.is(code.clone()), "expected {}, got {error:?}", code.as_str());
    let Json::Object(details) = details else {
        panic!("details are an object")
    };
    for (name, value) in &details {
        assert_eq!(error.detail(name), Some(value), "{name} of {error:?}");
    }
    error
}
