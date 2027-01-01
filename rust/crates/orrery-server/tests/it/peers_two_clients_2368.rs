//! Two independent clients converge after they reconnect (#2368), from
//! packages/daemon/test/peers-two-clients-2368.test.ts. A real daemon serves the peer reads and
//! `peers.changed` over the journal-backed service and a JSONL mailbox journal. Each client reads only
//! when it connects and when the daemon tells it something changed, as the app does. While messages are
//! sent, received and participants come and go, each loses its connection at another moment, and the
//! daemon is restarted over the same journal. In the end both show exactly what the journal holds, and
//! neither ever showed a participant or message the journal does not have. Synthetic credentials and ids.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_auth::principal::PresetName;
use orrery_base::{Json, json, system_clock};
use orrery_core::features::only_features;
use orrery_core::peers::*;
use orrery_js::json::{from_value, to_value};
use orrery_model::{PeerAttempt, PeerCloseReason, PeerDeliveredVia, PeerDeliveryMode};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions};
use orrery_protocol::generated::peers::PEERS_CHANGED;
use orrery_server::DaemonHandle;
use orrery_store::{JsonlMailboxJournal, MailboxJournal};
use pretty_assertions::assert_eq;
use tokio::sync::Notify;
use tokio::task::{JoinHandle, spawn_local};

use crate::peers::{World, caller, peers, registration, result, scope};
use crate::support::{Arrived, Client, run};

const ROOT: &str = "run-two-clients";
/// Smaller than the traffic, so every read pages.
const PAGE: i64 = 5;

fn journal(dir: &Path) -> JsonlMailboxJournal {
    JsonlMailboxJournal::new(dir.to_str().unwrap(), system_clock(), None)
}

/// Each participant's state, and each message's delivery states.
#[derive(Debug, Default, PartialEq)]
struct Shown {
    participants: BTreeMap<String, String>,
    messages: BTreeMap<String, BTreeSet<String>>,
}

impl Shown {
    fn ids(&self) -> BTreeSet<String> {
        self.participants.keys().chain(self.messages.keys()).cloned().collect()
    }
}

/// The daemon that serves now: a restart replaces it.
type Serving = Rc<RefCell<Rc<DaemonHandle>>>;

/// What a client shows of the wire's answers.
struct App {
    at: Serving,
    token: String,
    shown: RefCell<Rc<Shown>>,
    ever_shown: RefCell<BTreeSet<String>>,
    /// How many reads gave one participant or message twice.
    repeats: Cell<usize>,
    connection: RefCell<Option<JoinHandle<()>>>,
}

impl App {
    fn new(at: &Serving, token: String) -> Rc<Self> {
        Rc::new(App {
            at: at.clone(),
            token,
            shown: RefCell::default(),
            ever_shown: RefCell::default(),
            repeats: Cell::new(0),
            connection: RefCell::default(),
        })
    }

    async fn connect(self: &Rc<Self>) {
        let daemon = self.at.borrow().clone();
        let mut socket = Client::open_as(&daemon, &self.token).await;
        socket.subscribe(json!({})).await;
        let app = self.clone();
        let connection = spawn_local(async move {
            // What changes during a read asks for one more after it, however much it was.
            let changed = Notify::new();
            let heard = async {
                loop {
                    match socket.next().await {
                        Arrived::Notification if socket.methods().last() == Some(&PEERS_CHANGED) => {
                            changed.notify_one();
                        }
                        Arrived::Closed(_) => return,
                        _ => {}
                    }
                }
            };
            // Nothing is replayed for what changed meanwhile: a reconnected client reads again.
            let reads = async {
                loop {
                    app.read(&daemon).await;
                    changed.notified().await;
                }
            };
            tokio::join!(heard, reads);
        });
        *self.connection.borrow_mut() = Some(connection);
    }

    /// The connection is lost, with no goodbye, and a read under way with it: that shows nothing.
    async fn lose(&self) {
        let connection = self.connection.take().unwrap();
        connection.abort();
        assert!(connection.await.unwrap_err().is_cancelled());
    }

    async fn read(&self, daemon: &DaemonHandle) {
        let call = async |method: &str, mut params: Json| {
            params["runId"] = json!(ROOT);
            result(daemon, &self.token, method, params).await
        };
        let participants = call("peers.participants.list", json!({})).await["participants"].clone();
        let participants: Vec<Json> = from_value(participants).unwrap();
        let mut messages: Vec<Json> = Vec::new();
        let mut asks = json!({ "limit": PAGE });
        loop {
            let page = call("peers.messages.list", asks.clone()).await;
            messages.extend(page["messages"].as_array().unwrap().iter().cloned());
            match page.get("nextCursor") {
                Some(cursor) => asks["cursor"] = cursor.clone(),
                None => break,
            }
        }
        let text = |of: &Json, name: &str| of[name].as_str().unwrap().to_owned();
        let deliveries = |message: &Json| {
            let deliveries = message["deliveries"].as_array().unwrap().iter();
            deliveries
                .map(|to| format!("{}:{}", text(to, "recipient"), text(to, "state")))
                .collect()
        };
        let shown = Shown {
            participants: (participants.iter())
                .map(|one| (text(one, "participantId"), text(one, "state")))
                .collect(),
            messages: (messages.iter())
                .map(|message| (text(message, "messageId"), deliveries(message)))
                .collect(),
        };
        let ids = shown.ids();
        if ids.len() != participants.len() + messages.len() {
            self.repeats.set(self.repeats.get() + 1);
        }
        self.ever_shown.borrow_mut().extend(ids);
        *self.shown.borrow_mut() = Rc::new(shown);
    }
}

/// The world, its mailbox's directory, and the daemon and the service as they are now.
struct Team {
    world: World,
    dir: tempfile::TempDir,
    daemon: Serving,
    service: RefCell<JournalPeerService>,
    sent: Cell<usize>,
}

impl Team {
    async fn start(world: &World, dir: &Path) -> (DaemonHandle, JournalPeerService) {
        let service = JournalPeerService::new(JournalPeerServiceOptions::new(Rc::new(journal(dir))));
        let daemon = world
            .serve(false, |options| options.peers = Some(peers(&service)))
            .await;
        (daemon, service)
    }

    async fn new() -> Self {
        let world = World::new();
        world.created(ROOT, json!({})).await;
        world.ownership.record(ROOT, "bot").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (daemon, service) = Team::start(&world, dir.path()).await;
        Team {
            world,
            dir,
            daemon: Rc::new(RefCell::new(Rc::new(daemon))),
            service: RefCell::new(service),
            sent: Cell::new(0),
        }
    }

    /// The daemon stops, and starts again over the same journal.
    async fn restart(&self) {
        let daemon = self.daemon.borrow().clone();
        daemon.close().await.unwrap();
        let (daemon, service) = Team::start(&self.world, self.dir.path()).await;
        *self.daemon.borrow_mut() = Rc::new(daemon);
        *self.service.borrow_mut() = service;
    }

    fn service(&self) -> JournalPeerService {
        self.service.borrow().clone()
    }

    async fn join(&self, name: &str) -> PeerCaller {
        caller(self.service().register(registration(ROOT, ROOT, name)).await.unwrap())
    }

    /// `count` messages from `from` to `to`, of which `to` receives the first few.
    async fn talk(&self, from: &PeerCaller, to: &PeerCaller, count: usize) {
        let service = self.service();
        for _ in 0..count {
            let sent = self.sent.get();
            self.sent.set(sent + 1);
            let input = PeerSendInput {
                to: vec![to.participant_id.clone()],
                body: "hello".to_owned(),
                idempotency_key: format!("m{sent}"),
                ..PeerSendInput::default()
            };
            service.send(from, input).await.unwrap();
        }
        let options = PeerClaimOptions {
            max_messages: Some(3),
            ..PeerClaimOptions::via(PeerDeliveredVia::Tools)
        };
        if let Some(claim) = service.claim(to, options).await.unwrap().claim_id {
            service.confirm(to, &claim).await.unwrap();
        }
    }

    /// What the journal's file holds now.
    async fn truth(&self) -> Shown {
        let state = journal(self.dir.path()).state(scope(ROOT).scope_id()).await.unwrap();
        let text = |value: Json| value.as_str().unwrap().to_owned();
        let deliveries = |message: &PeerMessageRecord| {
            let deliveries = message.deliveries.values();
            deliveries
                .map(|to| format!("{}:{}", to.recipient, text(to_value(&to.state))))
                .collect()
        };
        Shown {
            participants: (state.participants.values())
                .map(|one| (one.participant_id.clone(), text(to_value(&one.state))))
                .collect(),
            messages: (state.messages.values())
                .map(|message| (message.envelope.message_id.clone(), deliveries(message)))
                .collect(),
        }
    }

    /// Every one of `apps` comes to show what the journal holds.
    async fn converged(&self, apps: &[&App]) {
        let truth = self.truth().await;
        let deadline = Instant::now() + Duration::from_secs(10);
        for app in apps {
            while **app.shown.borrow() != truth && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(**app.shown.borrow(), truth);
        }
    }
}

#[test]
fn converge_on_the_journal_after_each_reconnects_and_the_daemon_restarts_with_no_phantom_ever_shown() {
    let _flag = only_features(&["peer-collaboration"]);
    run(async {
        let team = Team::new().await;
        let one = App::new(&team.daemon, team.world.token("laptop", PresetName::Owner).await);
        let two = App::new(&team.daemon, team.world.token("bot", PresetName::Client).await);
        let a = team.join("a").await;
        let b = team.join("b").await;
        tokio::join!(one.connect(), two.connect());
        team.talk(&a, &b, 7).await;
        // Both clients follow the traffic while connected.
        team.converged(&[&one, &two]).await;

        // One loses its connection while messages go on; the other does not.
        one.lose().await;
        let stale = one.shown.borrow().clone();
        let c = team.join("c").await;
        team.talk(&b, &c, 6).await;
        let closed = PeerCloseReason::StepCompleted;
        let service = team.service();
        service.close(&a.scope_id, &a.participant_id, closed).await.unwrap();
        // It keeps what it had, and the other goes on.
        team.converged(&[&two]).await;
        assert!(Rc::ptr_eq(&one.shown.borrow(), &stale));
        assert_ne!(*one.shown.borrow(), *two.shown.borrow());
        // It reconnects in the middle of a burst, and the other drops in the same burst.
        tokio::join!(team.talk(&c, &b, 6), one.connect(), two.lose());
        team.converged(&[&one]).await;

        // The daemon stops with both clients gone, and starts again over the same journal.
        one.lose().await;
        team.restart().await;
        let service = team.service();
        let resumed = service.advance_generation(PeerAdvance {
            scope_id: b.scope_id.clone(),
            participant_id: b.participant_id.clone(),
            attempt: PeerAttempt::new("step-b-2".to_owned()),
            delivery_mode: PeerDeliveryMode::Tools,
        });
        let b = caller(resumed.await.unwrap());
        tokio::join!(two.connect(), team.talk(&b, &c, 4));
        one.connect().await;
        team.talk(&c, &b, 3).await;
        team.converged(&[&one, &two]).await;

        let real = team.truth().await.ids();
        for app in [&one, &two] {
            assert_eq!(app.ever_shown.borrow().difference(&real).count(), 0);
            assert_eq!(app.repeats.get(), 0);
            app.lose().await;
        }
        // A new generation is the same participant, not a further one.
        assert_eq!((team.sent.get(), real.len()), (26, 3 + 26));
        let daemon = team.daemon.borrow().clone();
        daemon.close().await.unwrap();
    });
}
