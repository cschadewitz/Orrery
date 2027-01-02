//! A scripted caller of the facade: what its own reads answer, who it is and what the clocks say.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::errors::code_of;
use orrery_auth::principal::{Permission, Principal};
use orrery_auth::{MethodContext, MethodTable};
use orrery_base::{Json, OrreryError, Result};
use orrery_js::{date, json};
use orrery_protocol::DashboardPacketKind;
use orrery_protocol::dashboard::parse_dashboard_packet;

use super::facade::{
    DASHBOARD_FACADE_READS, DashboardCalls, DashboardFacadeSource, DashboardFleetSource, DashboardIdentity,
    DashboardRole, dashboard_methods,
};
use super::watch_testing::owner;

pub const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
pub const INSTANCE: &str = "22222222-2222-4222-8222-222222222222";

pub type During = Box<dyn FnOnce(&Script)>;
type Answers = Box<dyn Fn(&str, &Json) -> Result<Json>>;

/// What the test says, and what the facade asked.
pub struct Script {
    pub principal: RefCell<Principal>,
    pub clock: Cell<i64>,
    pub draining: Cell<bool>,
    /// Whether the caller is the dashboard's own page.
    pub page: Cell<bool>,
    pub answered: RefCell<HashSet<String>>,
    pub fail: RefCell<HashMap<String, OrreryError>>,
    /// Run inside the next read, to move the caller's authority or the store mid-call.
    pub during: RefCell<Option<During>>,
    pub calls: RefCell<Vec<(String, Json)>>,
    answers: Answers,
}

impl Script {
    pub fn fail(&self, method: &str, error: OrreryError) {
        self.fail.borrow_mut().insert(method.to_owned(), error);
    }
    /// How many reads of `method` the facade made.
    pub fn made(&self, method: &str) -> usize {
        self.asked(method).len()
    }
    /// The params of every read of `method`, in order.
    pub fn asked(&self, method: &str) -> Vec<Json> {
        let calls = self.calls.borrow();
        let of = calls.iter().filter(|(name, _)| name == method);
        of.map(|(_, params)| params.clone()).collect()
    }
    pub fn pass(&self, ms: i64) {
        self.clock.set(self.clock.get() + ms);
    }
    pub fn becomes(&self, principal: Principal) {
        *self.principal.borrow_mut() = principal;
    }
    pub fn answers(&self, methods: &[&str]) {
        *self.answered.borrow_mut() = methods.iter().map(|method| (*method).to_owned()).collect();
    }
    pub fn stops(&self, method: &str) {
        self.answered.borrow_mut().remove(method);
    }
    pub fn resumes(&self, method: &str) {
        self.answered.borrow_mut().insert(method.to_owned());
    }
}

struct Caller(Rc<Script>);

#[async_trait(?Send)]
impl DashboardCalls for Caller {
    fn current(&self, _: &MethodContext) -> Result<Principal> {
        Ok(self.0.principal.borrow().clone())
    }
    fn answers(&self, method: &str) -> bool {
        self.0.answered.borrow().contains(method)
    }
    async fn read(&self, method: &'static str, params: Json, _: &MethodContext) -> Result<Json> {
        self.0.calls.borrow_mut().push((method.to_owned(), params.clone()));
        let during = self.0.during.borrow_mut().take();
        if let Some(during) = during {
            during(&self.0);
        }
        tokio::task::yield_now().await;
        if let Some(error) = self.0.fail.borrow().get(method) {
            return Err(error.clone());
        }
        (self.0.answers)(method, &params)
    }
    /// The browser session a test puts on the call.
    fn limit_key(&self, invocation: &MethodContext) -> Option<String> {
        let tab = invocation.coordinator_thread.as_ref();
        tab.map(|name| format!("session:{name}"))
    }
    fn is_page(&self, _: &MethodContext) -> bool {
        self.0.page.get()
    }
}

pub struct Facade {
    pub script: Rc<Script>,
    pub table: MethodTable,
}

/// What a facade is made with beside its script.
pub struct Boot {
    pub principal: Principal,
    pub fleet: Option<Rc<dyn DashboardFleetSource>>,
    /// The wall clock when the test's clock says zero.
    pub at: &'static str,
}

impl Default for Boot {
    fn default() -> Self {
        Boot {
            principal: owner(),
            fleet: None,
            at: "2026-10-04T12:00:05.000Z",
        }
    }
}

impl Facade {
    pub fn new(boot: Boot, answers: impl Fn(&str, &Json) -> Result<Json> + 'static) -> Self {
        let script = Rc::new(Script {
            principal: RefCell::new(boot.principal),
            clock: Cell::new(0),
            draining: Cell::new(false),
            page: Cell::new(false),
            answered: RefCell::default(),
            fail: RefCell::default(),
            during: RefCell::default(),
            calls: RefCell::default(),
            answers: Box::new(answers),
        });
        script.answers(&DASHBOARD_FACADE_READS);
        let of = |read: fn(&Script) -> i64, from: i64| {
            let script = script.clone();
            Rc::new(move || from + read(&script))
        };
        let (draining, monotonic) = (script.clone(), script.clone());
        let table = dashboard_methods(DashboardFacadeSource {
            identity: DashboardIdentity {
                workspace_id: WORKSPACE.to_owned(),
                instance_id: INSTANCE.to_owned(),
            },
            role: if boot.fleet.is_some() {
                DashboardRole::Hub
            } else {
                DashboardRole::Standalone
            },
            fleet: boot.fleet,
            run_media: None,
            started_at: date::parse("2026-10-04T09:00:00.000Z").unwrap(),
            read_only: false,
            draining: Rc::new(move || Ok(draining.draining.get())),
            calls: Rc::new(Caller(script.clone())),
            now: of(|script| script.clock.get(), date::parse(boot.at).unwrap()),
            monotonic_ms: Rc::new(move || monotonic.clock.get() as f64),
        });
        Facade { script, table }
    }

    /// One call, its params parsed as the server parses them.
    pub async fn call_as(&self, method: &str, params: Json, invocation: MethodContext) -> Result<Json> {
        let method = &self.table[method];
        (method.handle)(method.params.parse(&params)?, invocation).await
    }

    pub async fn call(&self, method: &str, params: Json) -> Result<Json> {
        self.call_as(method, params, MethodContext::default()).await
    }

    /// The code a call is refused with.
    pub async fn refused(&self, method: &str, params: Json) -> String {
        code_of(&self.call(method, params).await.expect_err("a refusal"))
    }

    /// A call's packet, which must fit its contract and must not answer `unchanged`.
    pub async fn packet(&self, method: &str, params: Json) -> Json {
        let packet = self.call(method, params).await.expect("a packet");
        assert!(!is_unchanged(&packet), "{method} answered unchanged");
        fits(method, &packet);
        packet
    }
}

/// `packet` passes its contract as it is, and the contract adds and drops nothing.
#[track_caller]
pub fn fits(method: &str, packet: &Json) {
    let kind = method.strip_prefix("dashboard.").and_then(DashboardPacketKind::parse);
    let written = json::parse(&json::stringify(packet)).unwrap();
    let parsed = parse_dashboard_packet(&written, Some(kind.expect("a dashboard method")));
    pretty_assertions::assert_eq!(parsed.expect("a packet of the contract"), *packet);
}

pub fn is_unchanged(packet: &Json) -> bool {
    packet["data"] == orrery_base::json!({ "unchanged": true })
}

/// The value of a part that must be `ok`.
#[track_caller]
pub fn ok(part: &Json) -> &Json {
    assert_eq!(part["state"], "ok", "{part}");
    &part["value"]
}

pub fn items(part: &Json) -> &Vec<Json> {
    ok(part)["items"].as_array().expect("items")
}

/// `field` of every item of a part.
pub fn each<'a>(part: &'a Json, field: &str) -> Vec<&'a Json> {
    items(part).iter().map(|item| &item[field]).collect()
}

pub fn state(value: &str) -> Json {
    orrery_base::json!({ "state": value })
}
pub fn unavailable(reason: &str) -> Json {
    orrery_base::json!({ "state": "unavailable", "reason": reason })
}

/// The credential `principal` holds, under another set of permissions.
pub fn narrowed(principal: Principal, permissions: &[Permission]) -> Principal {
    Principal {
        permissions: permissions.iter().copied().collect(),
        ..principal
    }
}
