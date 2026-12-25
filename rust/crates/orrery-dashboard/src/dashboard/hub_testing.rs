//! A manual clock, and members that are not daemons: what the hub's tests read.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Resolver, Result, Subscription, json};
use orrery_delegation::remote_client::{RemoteFault, RemoteUnreachable};
use orrery_js::date;
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::remote_access::{Connection, TunnelRefusal, TunnelRefusalCode};
use orrery_protocol::{DASHBOARD_OVERVIEW_METHOD, ProtocolError};
use orrery_testkit::settle;
use tokio::io::{AsyncReadExt as _, DuplexStream, duplex};

use super::hub::{
    AskOptions, Asked, DashboardHub, DashboardHubOptions, HubClock, HubRelayedKind, HubTransport, MemberLink,
    MemberLinks, MemberParams, StreamConnect,
};

pub const MEMBER_WORKSPACE: &str = "33333333-3333-4333-8333-333333333333";

type Run = Box<dyn FnOnce()>;

/// A clock the test moves. Timers run in order of when they are due.
#[derive(Default)]
pub struct ManualClock {
    at: Cell<f64>,
    next: Cell<u64>,
    timers: Rc<RefCell<Vec<(u64, f64, Run)>>>,
}

impl HubClock for ManualClock {
    fn now(&self) -> i64 {
        date::parse("2026-12-11T12:00:00Z").unwrap() + self.at.get() as i64
    }
    fn monotonic(&self) -> f64 {
        self.at.get()
    }
    fn set_timeout(&self, run: Run, ms: f64) -> Subscription {
        let id = self.next.replace(self.next.get() + 1);
        self.timers.borrow_mut().push((id, self.at.get() + ms, run));
        let timers = self.timers.clone();
        Subscription::new(move || {
            let at = timers.borrow().iter().position(|(one, ..)| *one == id);
            let removed = at.map(|at| timers.borrow_mut().remove(at));
            drop(removed);
        })
    }
}

impl ManualClock {
    /// Move on by `ms` and run no timer: as if every read stopped finishing.
    pub fn jump(&self, ms: i64) {
        self.at.set(self.at.get() + ms as f64);
    }
    /// Move on by `ms`, running every timer that falls due on the way and letting what each started
    /// settle.
    pub async fn advance(&self, ms: i64) {
        let until = self.at.get() + ms as f64;
        loop {
            let due = {
                let timers = self.timers.borrow();
                let due = timers.iter().enumerate().filter(|(_, (_, due, _))| *due <= until);
                due.min_by(|(_, a), (_, b)| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
                    .map(|(at, _)| at)
            };
            let Some(due) = due else { break };
            let (_, at, run) = self.timers.borrow_mut().remove(due);
            self.at.set(self.at.get().max(at));
            run();
            settle().await;
        }
        self.at.set(until);
        settle().await;
    }
}

pub fn remote(id: &str) -> RemoteDaemonSpec {
    serde_json::from_value(json!({
        "id": id,
        "name": format!("Member {id}"),
        "destination": format!("ops@{id}.example.invalid"),
    }))
    .expect("a remote")
}

pub fn fault(code: &str) -> OrreryError {
    let error: ProtocolError = serde_json::from_value(json!({ "code": code, "message": "synthetic" })).unwrap();
    OrreryError::foreign(RemoteFault::new(DASHBOARD_OVERVIEW_METHOD, &error))
}
pub fn unreachable(cause: &str) -> OrreryError {
    OrreryError::foreign(RemoteUnreachable::new(
        DASHBOARD_OVERVIEW_METHOD,
        OrreryError::plain(cause),
    ))
}
pub fn tunnel(code: TunnelRefusalCode) -> OrreryError {
    OrreryError::foreign(TunnelRefusal(code))
}
/// `delegationRefusal`
pub fn refusal(reason: &str, mut details: Json) -> OrreryError {
    details["remote"] = "build-box".into();
    details["reason"] = reason.into();
    let message = "synthetic message with build-box.example.invalid";
    OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details)
}

type Answer = Rc<dyn Fn(&'static str, Json) -> Promise<Result<Json>>>;

/// A member that is only counters and one scripted answer. `dial` opens a transport whose streams
/// are in memory; one `ask` stands for one proved connection: it opens one stream, and waits for the
/// answer. The connection fails as soon as its stream ends, as a real one does, unless it `lingers`.
pub struct FakeMember {
    pub dials: Cell<usize>,
    pub transports: Cell<usize>,
    pub closed: Cell<usize>,
    pub connects: Cell<usize>,
    pub started: Cell<usize>,
    pub active: Cell<usize>,
    pub peak: Cell<usize>,
    pub lingers: Cell<bool>,
    /// What finding the link, dialing and the proof answer instead, when the test says so.
    pub link_fails: RefCell<Option<OrreryError>>,
    pub dial_fails: RefCell<Option<OrreryError>>,
    pub ask_fails: RefCell<Option<OrreryError>>,
    /// The credential the link is enrolled with.
    pub credential: RefCell<String>,
    pub methods: RefCell<Vec<&'static str>>,
    /// `hello.hostReadingMethods`.
    pub host_reading_methods: RefCell<Option<Vec<String>>>,
    pub asked: RefCell<Vec<(&'static str, Json)>>,
    dial_gate: RefCell<Option<Promise<()>>>,
    answer: RefCell<Answer>,
    /// The other ends of the streams: held, so each lives until the hub ends it.
    ends: RefCell<Vec<DuplexStream>>,
}

impl FakeMember {
    pub fn new(answer: impl Fn(&'static str, Json) -> Promise<Result<Json>> + 'static) -> Rc<Self> {
        let mut methods = vec![DASHBOARD_OVERVIEW_METHOD];
        methods.extend(HubRelayedKind::ALL.map(HubRelayedKind::method));
        Rc::new(FakeMember {
            dials: Cell::default(),
            transports: Cell::default(),
            closed: Cell::default(),
            connects: Cell::default(),
            started: Cell::default(),
            active: Cell::default(),
            peak: Cell::default(),
            lingers: Cell::new(false),
            link_fails: RefCell::default(),
            dial_fails: RefCell::default(),
            ask_fails: RefCell::default(),
            credential: RefCell::new("credential".to_owned()),
            methods: RefCell::new(methods),
            host_reading_methods: RefCell::default(),
            asked: RefCell::default(),
            dial_gate: RefCell::default(),
            answer: RefCell::new(Rc::new(answer)),
            ends: RefCell::default(),
        })
    }

    /// A member whose calls wait until the test releases them, then answer `RUN_NOT_FOUND`.
    pub fn held() -> (Rc<Self>, Rc<Held>) {
        let held = Rc::new(Held::default());
        let calls = held.clone();
        let member = Self::new(move |_, _| {
            let (promise, resolver) = Promise::with_resolver();
            calls.0.borrow_mut().push_back(resolver);
            promise
        });
        (member, held)
    }

    /// Dials wait until the answer is resolved.
    pub fn hold_dial(&self) -> Resolver<()> {
        let (gate, open) = Promise::with_resolver();
        *self.dial_gate.borrow_mut() = Some(gate);
        open
    }
}

/// The calls a held member has out.
#[derive(Default)]
pub struct Held(RefCell<VecDeque<Resolver<Result<Json>>>>);

impl Held {
    /// Let the oldest held call answer.
    pub fn release(&self) {
        let oldest = self.0.borrow_mut().pop_front();
        if let Some(call) = oldest {
            call.resolve(Err(fault("RUN_NOT_FOUND")));
        }
    }
    pub fn release_all(&self) {
        while !self.0.borrow().is_empty() {
            self.release();
        }
    }
}

struct Link(Rc<FakeMember>);
struct Transport(Rc<FakeMember>);

fn more(count: &Cell<usize>) {
    count.set(count.get() + 1);
}

#[async_trait(?Send)]
impl HubTransport for Transport {
    fn connect(&self) -> Result<Box<dyn Connection>> {
        more(&self.0.connects);
        let (ours, theirs) = duplex(64);
        self.0.ends.borrow_mut().push(theirs);
        Ok(Box::new(ours))
    }
    async fn close(&self) {
        more(&self.0.closed);
    }
}

#[async_trait(?Send)]
impl MemberLink for Link {
    fn workspace_id(&self) -> &str {
        MEMBER_WORKSPACE
    }
    fn binding(&self) -> String {
        self.0.credential.borrow().clone()
    }
    fn transport_key(&self) -> String {
        self.0.credential.borrow().clone()
    }
    async fn dial(&self) -> Result<Rc<dyn HubTransport>> {
        more(&self.0.dials);
        let gate = self.0.dial_gate.borrow().clone();
        if let Some(gate) = gate {
            gate.await;
        }
        if let Some(error) = &*self.0.dial_fails.borrow() {
            return Err(error.clone());
        }
        more(&self.0.transports);
        Ok(Rc::new(Transport(self.0.clone())))
    }
    async fn ask(
        &self,
        connect: StreamConnect,
        method: &'static str,
        params: MemberParams<'_>,
        _: &AskOptions,
    ) -> Result<Asked> {
        let member = &self.0;
        let mut stream = connect()?;
        more(&member.started);
        more(&member.active);
        member.peak.set(member.peak.get().max(member.active.get()));
        let asked = async {
            if let Some(error) = &*member.ask_fails.borrow() {
                return Err(error.clone());
            }
            let release = "0.0.0-member".to_owned();
            if !member.methods.borrow().contains(&method) {
                return Ok(Asked { release, answer: None });
            }
            let params = params(member.host_reading_methods.borrow().as_deref());
            member.asked.borrow_mut().push((method, params.clone()));
            let answer = member.answer.borrow().clone();
            let answer = answer(method, params);
            let mut byte = [0];
            let ended = async {
                if member.lingers.get() {
                    std::future::pending::<()>().await;
                }
                let _ = stream.read(&mut byte).await;
            };
            tokio::select! {
                answer = answer => Ok(Asked { release, answer: Some(answer?) }),
                () = ended => Err(unreachable("ECONNRESET")),
            }
        };
        let asked = asked.await;
        member.active.set(member.active.get() - 1);
        asked
    }
}

struct Links(HashMap<String, Rc<FakeMember>>);

impl MemberLinks for Links {
    fn link(&self, remote: &RemoteDaemonSpec, _: i64) -> Result<Rc<dyn MemberLink>> {
        let member = &self.0[&remote.id];
        if let Some(error) = &*member.link_fails.borrow() {
            return Err(error.clone());
        }
        Ok(Rc::new(Link(member.clone())))
    }
}

/// A hub of `members`, on a clock the test moves.
pub fn hub_of(members: &[(&str, &Rc<FakeMember>)], concurrency: Option<usize>) -> (DashboardHub, Rc<ManualClock>) {
    let clock = Rc::new(ManualClock::default());
    let ids: Vec<String> = members.iter().map(|(id, _)| (*id).to_owned()).collect();
    let links = members.iter().map(|(id, member)| ((*id).to_owned(), (*member).clone()));
    let links = Rc::new(Links(links.collect()));
    let remotes = ids.clone();
    let remotes = Rc::new(move || remotes.iter().map(|id| remote(id)).collect());
    let mut options = DashboardHubOptions::new(remotes, ids, links);
    options.clock = clock.clone();
    if let Some(concurrency) = concurrency {
        options.concurrency = concurrency;
    }
    (DashboardHub::new(options).unwrap(), clock)
}
