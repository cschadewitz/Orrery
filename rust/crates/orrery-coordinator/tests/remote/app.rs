//! The desktop app at the far side of a relay: each `coordinator.relay.call` its connection is sent is
//! made on the bundled daemon, and answered with `coordinator.relay.result`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_auth::Principal;
use orrery_auth::principal::{Permission, PresetName, PrincipalKind, unrestricted};
use orrery_base::{Json, OrreryError, Result, json, spawn};
use orrery_coordinator::gateway::{
    CoordinatorGateway, CoordinatorGatewayOptions, CoordinatorLinkedRoutes, SessionWork,
};
use orrery_coordinator::relay::{CoordinatorRelays, CoordinatorRelaysOptions, RelayConnection};
use orrery_protocol::{
    COORDINATOR_RELAY_START, CoordinatorRelayCallParams, CoordinatorRelayOfferParams,
    CoordinatorRelayOfferParamsTarget, CoordinatorRelayOfferResult, NotificationMessage, OperatorTarget,
};
use orrery_schema::Parse;

use crate::daemon::{Answer, RemoteDaemon};
use crate::support::{ask_everything, invoke, typed};

/// The coordinator's daemon.
pub const WORKSPACE: &str = "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";
pub const OWNER: &str = "owner";

/// Who the coordinator's daemon reads the relay's credential as.
pub fn relay_principal() -> String {
    format!("coordinator-{WORKSPACE}")
}

/// The principal of a connection to the coordinator's daemon.
pub fn principal(id: &str, permissions: &[Permission]) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(format!("cred-{id}")),
        permissions: permissions.iter().copied().collect(),
        scope: unrestricted(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

/// `owner`, who may use the coordinator.
pub fn owner() -> Principal {
    principal(OWNER, &[Permission::CoordinatorUse])
}

/// The app's own daemon, and the credentials the app may hold there.
pub struct Bundled {
    pub daemon: Rc<RemoteDaemon>,
    pub coordinator: String,
    pub owner: String,
}

pub async fn bundled() -> Bundled {
    let daemon = RemoteDaemon::start().await;
    Bundled {
        coordinator: daemon.issue(&relay_principal(), PresetName::Coordinator).await,
        owner: daemon.issue("local-owner", PresetName::Owner).await,
        daemon,
    }
}

/// How the app answers a start request; `None` leaves it unanswered.
pub type Decide = Box<dyn Fn() -> Option<Answer>>;

pub struct App {
    this: Weak<App>,
    relays: CoordinatorRelays,
    daemon: Rc<RemoteDaemon>,
    token: String,
    decide: Option<Decide>,
    pub open: Cell<bool>,
    pub who: RefCell<Option<Principal>>,
    /// Calls are left unanswered while this is on.
    pub hold: Cell<bool>,
    /// The calls sent to it.
    pub sent: RefCell<Vec<Json>>,
}

impl App {
    /// An app of `owner`'s that calls its daemon with `token`.
    pub fn new(relays: &CoordinatorRelays, daemon: &Rc<RemoteDaemon>, token: &str) -> Rc<Self> {
        Self::deciding(relays, daemon, token, None)
    }

    pub fn deciding(
        relays: &CoordinatorRelays,
        daemon: &Rc<RemoteDaemon>,
        token: &str,
        decide: Option<Decide>,
    ) -> Rc<Self> {
        Rc::new_cyclic(|this| App {
            this: this.clone(),
            relays: relays.clone(),
            daemon: daemon.clone(),
            token: token.to_owned(),
            decide,
            open: Cell::new(true),
            who: RefCell::new(Some(owner())),
            hold: Cell::new(false),
            sent: RefCell::default(),
        })
    }

    pub fn connection(&self) -> Rc<dyn RelayConnection> {
        self.this.upgrade().unwrap()
    }

    /// The methods it was sent.
    pub fn relayed(&self) -> Vec<String> {
        let sent = self.sent.borrow();
        sent.iter()
            .map(|call| call["method"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Offers a relay to `target`, as the principal of this connection.
    pub async fn offer(&self, target: &OperatorTarget, name: &str) -> Result<CoordinatorRelayOfferResult> {
        let who = self.who.borrow().clone().unwrap();
        self.offer_as(&who, target, name).await
    }

    pub async fn offer_as(
        &self,
        who: &Principal,
        target: &OperatorTarget,
        name: &str,
    ) -> Result<CoordinatorRelayOfferResult> {
        let params = CoordinatorRelayOfferParamsTarget {
            target: target.clone(),
            name: name.to_owned(),
        };
        self.relays.offer(&self.connection(), who, &params.into()).await
    }

    pub async fn withdraw(&self) -> Result<CoordinatorRelayOfferResult> {
        let params: CoordinatorRelayOfferParams = typed(json!({ "withdraw": true }));
        self.relays.offer(&self.connection(), &owner(), &params).await
    }

    /// Whether `result` was taken as the answer to `call`, a call this or another app was sent.
    pub fn answers(&self, call: &Json, answer: Answer) -> bool {
        let params = typed(result_of(call, answer));
        self.relays.result(&self.connection(), &params).accepted
    }
}

/// The `coordinator.relay.result` for `call`.
pub fn result_of(call: &Json, answer: Answer) -> Json {
    let (relay, call) = (&call["relay"], &call["call"]);
    match answer {
        Ok(result) => json!({ "relay": relay, "call": call, "outcome": "ok", "result": result }),
        Err(error) => json!({
            "relay": relay,
            "call": call,
            "outcome": "error",
            "error": { "code": error.code, "message": "x" },
        }),
    }
}

impl RelayConnection for App {
    fn send(&self, message: NotificationMessage) -> bool {
        if !self.open.get() {
            return false;
        }
        let call = message.params.unwrap();
        CoordinatorRelayCallParams::parse(&call).unwrap();
        self.sent.borrow_mut().push(call.clone());
        if self.hold.get() {
            return true;
        }
        let app = self.this.upgrade().unwrap();
        let method = call["method"].as_str().unwrap().to_owned();
        let decide = app.decide.as_ref().filter(|_| method == COORDINATOR_RELAY_START);
        let decided = decide.map(|decide| decide());
        spawn(async move {
            let answer = match decided {
                Some(decided) => decided,
                None => Some(app.daemon.rpc(&app.token, &method, call["params"].clone()).await),
            };
            if let Some(answer) = answer {
                app.answers(&call, answer);
            }
        });
        true
    }

    fn current(&self) -> Option<Principal> {
        self.open.get().then(|| self.who.borrow().clone()).flatten()
    }
}

/// The relays of the coordinator's daemon, which wait two seconds for an answer and probe every time.
pub fn relays_with(change: impl FnOnce(&mut CoordinatorRelaysOptions)) -> CoordinatorRelays {
    let workspace = Rc::new(|| Box::pin(async { Ok(WORKSPACE.to_owned()) }) as _);
    let mut options = CoordinatorRelaysOptions::new(workspace, Rc::new(Vec::new));
    options.fresh_ms = 0;
    options.timeout_ms = 2000;
    change(&mut options);
    CoordinatorRelays::new(options)
}

pub fn relays() -> CoordinatorRelays {
    relays_with(|_| {})
}

/// The relays as the gateway reaches them.
pub struct Routes(pub CoordinatorRelays);

#[async_trait(?Send)]
impl CoordinatorLinkedRoutes for Routes {
    fn ids(&self, owner: Option<&str>) -> Vec<String> {
        self.0.ids(owner)
    }

    fn enrolled_by(&self, id: &str) -> Option<String> {
        self.0.offered_by(id)
    }

    async fn session<'a>(&'a self, id: &'a str, owner: &'a str, work: SessionWork<'a>) -> Result<()> {
        self.0.session(id, owner, async |session| work(session).await).await
    }
}

/// A gateway that reads and makes nothing on its own daemon.
pub fn gateway(linked: Rc<dyn CoordinatorLinkedRoutes>) -> CoordinatorGateway {
    let mut options = CoordinatorGatewayOptions::new(invoke(async |_| Err(OrreryError::plain("nothing is read here"))));
    options.approvals = Some(Rc::new(|| Some(ask_everything())));
    options.may_act = Some(Rc::new(|_, _| true));
    options.execute = Some(Rc::new(|_| Box::pin(async { Err(OrreryError::plain("never")) })));
    options.linked = Some(linked);
    CoordinatorGateway::new(options)
}
