//! What the gateway's tests share: a call that checks its deadline as the guarded table does, and the
//! parts of an answer a test compares.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{Json, JsonObject, OrreryError, Result};
use orrery_coordinator::gateway::{
    CoordinatorDispatchLapsed, CoordinatorExecute, CoordinatorExecution, Due, ExecutedAnswer, ExecutedOutcome,
    GatedCall, GatewayAnswer, GatewayCall,
};
use orrery_model::CoordinatorVia;

/// An approved call, answered by `answer` once its deadline was asked, last, before the handler (#1885).
pub fn execute(answer: impl AsyncFn(CoordinatorExecution) -> Result<Json> + 'static) -> CoordinatorExecute {
    let answer = Rc::new(answer);
    Rc::new(move |call| {
        let answer = answer.clone();
        Box::pin(async move {
            if !(call.due)() {
                return Err(OrreryError::foreign(CoordinatorDispatchLapsed));
            }
            answer(call).await
        })
    })
}

pub fn via(thread: &str, action: &str) -> CoordinatorVia {
    CoordinatorVia {
        coordinator: thread.to_owned(),
        action: action.to_owned(),
        mandate: None,
    }
}

/// An approval's deadline that has not passed.
pub fn due() -> Due {
    Rc::new(|| true)
}

/// One that has.
pub fn lapsed() -> Due {
    Rc::new(|| false)
}

/// One that passes after it was asked once: between the gateway's own check and the dispatch.
pub fn lapses_once_asked() -> Due {
    let asked = Cell::new(false);
    Rc::new(move || !asked.replace(true))
}

/// `{ ...base, ...over }`.
pub fn with(mut base: Json, over: Json) -> Json {
    let Json::Object(over) = over else {
        panic!("not an object: {over}");
    };
    base.as_object_mut().expect("an object").extend(over);
    base
}

pub fn object(value: Json) -> JsonObject {
    match value {
        Json::Object(fields) => fields,
        other => panic!("not an object: {other}"),
    }
}

/// The call as an action to journal.
#[track_caller]
pub fn gated(call: GatewayCall) -> GatedCall {
    match call {
        GatewayCall::Gated(gated) => gated,
        GatewayCall::Answered(answer) => panic!("not gated: {answer:?}"),
    }
}

/// The call's answer.
#[track_caller]
pub fn answered(call: GatewayCall) -> GatewayAnswer {
    match call {
        GatewayCall::Answered(answer) => answer,
        GatewayCall::Gated(gated) => panic!("gated: {gated:?}"),
    }
}

/// `outcome` and `code`, as the TypeScript answer has them.
pub fn came_to(call: &GatewayCall) -> (&'static str, Option<&str>) {
    match call {
        GatewayCall::Gated(_) => ("gated", None),
        GatewayCall::Answered(answer) => (answer.outcome.as_str(), answer.code.as_deref()),
    }
}

/// An approved call that failed before it was made, with this code.
#[track_caller]
pub fn assert_not_made(answer: &ExecutedAnswer, code: &str) {
    assert_eq!(
        (answer.outcome, answer.made, answer.code.as_deref()),
        (ExecutedOutcome::Failed, false, Some(code)),
        "{answer:?}"
    );
}
