//! People who answer what a session asks.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_contracts::acp::{PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::{AskPermission, PermissionInvocation};

/// Every permission a person was asked for, and how they answer.
pub struct Person {
    pub asked: RefCell<Vec<RequestPermissionRequest>>,
    answer: Box<dyn Fn(&RequestPermissionRequest, Option<&PermissionInvocation>) -> PermissionOptionKind>,
}

impl Person {
    pub fn who(
        answer: impl Fn(&RequestPermissionRequest, Option<&PermissionInvocation>) -> PermissionOptionKind + 'static,
    ) -> Rc<Person> {
        Rc::new(Person {
            asked: RefCell::default(),
            answer: Box::new(answer),
        })
    }

    pub fn allowing_once() -> Rc<Person> {
        Person::who(|_, _| PermissionOptionKind::AllowOnce)
    }

    pub fn declining() -> Rc<Person> {
        Person::who(|_, _| PermissionOptionKind::RejectOnce)
    }

    pub fn ask(self: &Rc<Self>) -> Option<AskPermission> {
        let person = self.clone();
        Some(Rc::new(move |request, invocation, _| {
            let kind = (person.answer)(&request, invocation.as_ref());
            let option = request
                .options
                .iter()
                .find(|option| option.kind == kind)
                .expect("that option");
            let id = option.option_id.to_string();
            person.asked.borrow_mut().push(request);
            Box::pin(async { Ok(Some(id)) })
        }))
    }

    /// The titles of what they were asked, in order.
    pub fn titles(&self) -> Vec<String> {
        self.asked.borrow().iter().map(title).collect()
    }
}

pub fn title(request: &RequestPermissionRequest) -> String {
    request.tool_call.0["title"].as_str().unwrap_or_default().to_owned()
}
