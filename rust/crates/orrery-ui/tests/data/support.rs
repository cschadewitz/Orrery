//! What several of these tests need.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::errors::code_of;
use orrery_base::{Json, JsonObject, OrreryError, Result};
use orrery_js::{date, json};
use orrery_protocol::{UiBinding, UiBindingResult, UiBindingResultOk};
use orrery_ui::data::UiDataInvoke;

pub type Bindings = IndexMap<String, UiBinding>;

/// The `data` of a spec.
pub fn bindings(data: Json) -> Bindings {
    json::from_value(data).unwrap()
}

/// `invoke` over a function of the method and its params.
pub fn answering(answer: impl Fn(&str, &JsonObject) -> Result<Json> + 'static) -> UiDataInvoke {
    Rc::new(move |method, params| {
        let answered = answer(method, &params);
        Box::pin(async move { answered })
    })
}

/// `Date.parse(text)`, of a time that is one.
pub fn instant(text: &str) -> i64 {
    date::parse(text).unwrap_or_else(|| panic!("{text} is not a time"))
}

pub fn state(result: &UiBindingResult) -> &'static str {
    result.state()
}

#[track_caller]
pub fn ok(result: &UiBindingResult) -> &UiBindingResultOk {
    match result {
        UiBindingResult::Ok(answer) => answer,
        other => panic!("expected ok, got {}", other.state()),
    }
}

/// The error's own code on the wire.
pub fn codes(error: &OrreryError) -> String {
    code_of(error)
}
