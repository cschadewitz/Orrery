//! Live questions that a test asks itself, without a run that is in a step.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::AbortSignal;
use orrery_model::GateOption;
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort, HumanInputQuery};
use orrery_run::live_input::{LiveDecisionIdentity, LiveDecisionTarget, LiveHumanInput, LiveInputBinding};

use super::people::Owner;

pub struct Ask {
    pub target: LiveDecisionTarget,
    pub query: Rc<HumanInputQuery>,
    pub result: HumanAnswer,
    pub owner: Rc<Owner>,
}

impl Ask {
    /// The question ended without an answer, and nothing was written.
    pub async fn expired(self) {
        assert_eq!(self.result.await.unwrap(), None);
        assert!(self.owner.emitted.borrow().is_empty());
    }
}

pub fn query(run_id: &str, request_id: &str, kind: HumanInputKind, live: LiveInputBinding) -> Rc<HumanInputQuery> {
    Rc::new(HumanInputQuery {
        run_id: run_id.to_owned(),
        step_run_id: "step".to_owned(),
        request_id: request_id.to_owned(),
        kind,
        question: "Execute?".to_owned(),
        options: vec![GateOption::new("allow".to_owned(), "Allow".to_owned())],
        permission_options: None,
        elicitation: None,
        needs_person: false,
        context: Default::default(),
        presentation: RefCell::default(),
        signal: None,
        answer_note: RefCell::default(),
        live: RefCell::new(Some(live)),
        on_note: None,
    })
}

/// A permission question of the instance `boot` that lives as long as `signal` does.
pub fn ask(port: &Rc<LiveHumanInput>, signal: AbortSignal, run_id: &str, request_id: &str) -> Ask {
    let owner = Rc::new(Owner::default());
    let identity = LiveDecisionIdentity {
        instance_id: "boot".to_owned(),
        session_id: "session".to_owned(),
        turn_id: "turn".to_owned(),
        invocation_id: request_id.to_owned(),
    };
    let target = LiveDecisionTarget {
        identity: identity.clone(),
        run_id: run_id.to_owned(),
        step_run_id: "step".to_owned(),
        request_id: request_id.to_owned(),
    };
    let live = LiveInputBinding {
        identity,
        signal,
        owner: owner.clone(),
    };
    let query = query(run_id, request_id, HumanInputKind::Permission, live);
    Ask {
        target,
        result: port.ask(query.clone()).unwrap(),
        query,
        owner,
    }
}
