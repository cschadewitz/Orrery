//! What a session calls back with, and the person who answers its asks.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::AskPermission;

/// What a callback was given, in order.
#[derive(Clone)]
pub struct Seen<T>(Rc<RefCell<Vec<T>>>);

impl<T: Clone> Seen<T> {
    pub fn new() -> Self {
        Seen(Rc::default())
    }

    pub fn push(&self, value: T) {
        self.0.borrow_mut().push(value);
    }

    pub fn all(&self) -> Vec<T> {
        self.0.borrow().clone()
    }
}

/// A person who gives each ask the option `answer` chooses, and the asks they were given.
pub fn answering(
    answer: impl Fn(&RequestPermissionRequest) -> &'static str + 'static,
) -> (AskPermission, Seen<RequestPermissionRequest>) {
    let asked = Seen::new();
    let given = asked.clone();
    let ask: AskPermission = Rc::new(move |request, _, _| {
        let chosen = answer(&request).to_owned();
        given.push(request);
        Box::pin(async { Ok(Some(chosen)) })
    });
    (ask, asked)
}

/// A person who gives every ask this `answer`, and their `note` with it.
pub fn answering_with_note(answer: &'static str, note: &'static str) -> AskPermission {
    Rc::new(move |_, invocation, _| {
        if let Some(on_note) = invocation.and_then(|invocation| invocation.on_note) {
            on_note(note);
        }
        Box::pin(async move { Ok(Some(answer.to_owned())) })
    })
}

/// The title of each tool call a person was asked about.
pub fn titles(asked: &Seen<RequestPermissionRequest>) -> Vec<String> {
    let title = |request: &RequestPermissionRequest| request.tool_call.title().unwrap_or_default().to_owned();
    asked.all().iter().map(title).collect()
}
