//! A stand-in for the linked daemons, as the gateway reaches them: sessions it counts, and calls a
//! test answers.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_coordinator::gateway::{
    CoordinatorCallScope, CoordinatorDaemonGrant, CoordinatorLinkedRoutes, ExecutedAnswer, ExecutedOutcome,
    GatewayAnswer, GatewayCall, GatewayOutcome, SessionWork,
};
use orrery_coordinator::linked_daemons::{BeforeSend, LinkedDaemonSession, LinkedSessionCalls, LinkedSessionFailure};
use orrery_protocol::{OperatorDiscovery, OperatorTarget};
use orrery_schema::Parse;

use crate::support;

/// The store of the daemon a test links.
pub fn there() -> OperatorTarget {
    support::typed(json!({
        "workspaceId": "7d8b5f0e-1f0a-4c6e-9d53-3a1f7c2b9e01",
        "instanceId": "7d8b5f0e-1f0a-4c6e-9d53-3a1f7c2b9e02",
    }))
}

/// `target`, served by another instance.
pub fn moved(target: &OperatorTarget) -> OperatorTarget {
    OperatorTarget {
        instance_id: orrery_sys::crypto::random_uuid(),
        ..target.clone()
    }
}

/// An empty page of runs in `target`, as `list_runs` answers.
pub fn page(target: &OperatorTarget) -> Json {
    json!({
        "target": target,
        "items": [],
        "asOf": "2026-12-11T00:00:00.000Z",
        "revision": "r1",
        "truncated": false,
        "restartRequired": false,
    })
}

type AnswerCall = Rc<dyn Fn(String, Json, Option<BeforeSend>) -> LocalBoxFuture<'static, Result<Json>>>;

/// How a linked daemon answers its calls.
pub fn answering(answer: impl AsyncFn(&str, Json, Option<BeforeSend>) -> Result<Json> + 'static) -> AnswerCall {
    let answer = Rc::new(answer);
    Rc::new(move |method, params, before_send| {
        let answer = answer.clone();
        Box::pin(async move { answer(&method, params, before_send).await })
    })
}

/// The linked daemons. A test changes what they are as it goes.
pub struct Stand {
    pub ids: RefCell<Vec<String>>,
    /// Who enrolled the links; `None` for nobody.
    pub enrolled_by: RefCell<Option<String>>,
    pub name: &'static str,
    pub target: OperatorTarget,
    /// The methods the daemon's hello lists, and those the credential there may call.
    pub methods: Vec<&'static str>,
    pub operations: Vec<&'static str>,
    pub tools: Vec<&'static str>,
    pub answer: AnswerCall,
    /// Every session fails with this before it opens.
    pub fail: Option<LinkedSessionFailure>,
    /// The daemon and the owner of each session asked for.
    pub sessions: RefCell<Vec<(String, String)>>,
    pub calls: Rc<RefCell<Vec<(String, Json)>>>,
}

impl Stand {
    /// `box`, which `laptop` enrolled.
    pub fn new(
        methods: &[&'static str],
        answer: impl AsyncFn(&str, Json, Option<BeforeSend>) -> Result<Json> + 'static,
    ) -> Self {
        Stand {
            ids: RefCell::new(vec!["box".to_owned()]),
            enrolled_by: RefCell::new(Some("laptop".to_owned())),
            name: "Build box",
            target: there(),
            methods: methods.to_vec(),
            operations: methods.to_vec(),
            tools: Vec::new(),
            answer: answering(answer),
            fail: None,
            sessions: RefCell::default(),
            calls: Rc::default(),
        }
    }

    pub fn owners(&self) -> Vec<String> {
        self.sessions.borrow().iter().map(|(_, owner)| owner.clone()).collect()
    }

    pub fn methods_called(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|(method, _)| method.clone()).collect()
    }
}

struct Calls {
    answer: AnswerCall,
    made: Rc<RefCell<Vec<(String, Json)>>>,
}

#[async_trait(?Send)]
impl LinkedSessionCalls for Calls {
    async fn call(&self, method: &str, params: Json, before_send: Option<BeforeSend>) -> Result<Json> {
        self.made.borrow_mut().push((method.to_owned(), params.clone()));
        (self.answer)(method.to_owned(), params, before_send).await
    }
}

#[async_trait(?Send)]
impl CoordinatorLinkedRoutes for Stand {
    fn ids(&self, _owner: Option<&str>) -> Vec<String> {
        self.ids.borrow().clone()
    }

    fn enrolled_by(&self, id: &str) -> Option<String> {
        self.ids.borrow().iter().any(|known| known == id).then_some(())?;
        self.enrolled_by.borrow().clone()
    }

    async fn session<'a>(&'a self, id: &'a str, owner: &'a str, work: SessionWork<'a>) -> Result<()> {
        self.sessions.borrow_mut().push((id.to_owned(), owner.to_owned()));
        if let Some(fail) = &self.fail {
            return Err(OrreryError::foreign(fail.clone()));
        }
        let mut discovery = support::discovery(&self.operations);
        discovery["target"] = json!(self.target);
        let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect();
        let session = LinkedDaemonSession {
            id: id.to_owned(),
            name: self.name.to_owned(),
            target: self.target.clone(),
            methods: names(&self.methods),
            discovery: OperatorDiscovery::parse(&discovery).unwrap(),
            tools: names(&self.tools),
            calls: Rc::new(Calls {
                answer: self.answer.clone(),
                made: self.calls.clone(),
            }),
        };
        work(session).await
    }
}

/// A thread of `owner`'s that approved every daemon, at `target`.
pub fn approved_scope(target: &OperatorTarget, owner: &str) -> CoordinatorCallScope {
    let target = target.clone();
    CoordinatorCallScope {
        owner: Some(owner.to_owned()),
        daemon_grant: Some(Rc::new(move |daemon| {
            Some(CoordinatorDaemonGrant {
                action_id: "act_0".to_owned(),
                daemon: daemon.to_owned(),
                target: target.clone(),
            })
        })),
        ..CoordinatorCallScope::new("thr_1")
    }
}

/// A thread of `laptop`'s that approved none.
pub fn unapproved_scope() -> CoordinatorCallScope {
    CoordinatorCallScope {
        owner: Some("laptop".to_owned()),
        ..CoordinatorCallScope::new("thr_1")
    }
}

#[track_caller]
pub fn answered(call: GatewayCall) -> GatewayAnswer {
    match call {
        GatewayCall::Answered(answer) => answer,
        GatewayCall::Gated(call) => panic!("proposed {call:?}"),
    }
}

/// The outcome and code of a call that was answered.
#[track_caller]
pub fn outcome(call: GatewayCall) -> (GatewayOutcome, Option<String>) {
    let answer = answered(call);
    (answer.outcome, answer.code)
}

pub fn denied(code: &str) -> (GatewayOutcome, Option<String>) {
    (GatewayOutcome::Denied, Some(code.to_owned()))
}

/// The outcome of an approved call, whether it was made, and its code.
pub fn came_to(answer: &ExecutedAnswer) -> (ExecutedOutcome, bool, Option<&str>) {
    (answer.outcome, answer.made, answer.code.as_deref())
}

/// Refused with nothing made.
pub fn not_made(code: &str) -> (ExecutedOutcome, bool, Option<&str>) {
    (ExecutedOutcome::Failed, false, Some(code))
}
