//! A daemon over stores in memory whose table has the two models' methods, and what a test asks it.
//!
//! `start_daemon` does not mount the models itself yet, so the harness does what server.ts does: the
//! models' methods in the table, the peer model only while its flag is on, and `hello` listing all
//! of it. Everything a caller meets is the daemon's own: its transport, its credentials and its
//! guard. A subscription's frames come from the server's own fan-out and pass the guard's gate, as
//! the socket has them do.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::guard::SubscribeScope;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope, unrestricted};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{
    Authorizer, AuthorizerOptions, DaemonAuthOptions, Method, MethodTable, RequestMeta, SubscriptionSource,
};
use orrery_base::{Json, Result, Subscription as Attached, json};
use orrery_js::json::{from_value, parse_slice, stringify, to_value};
use orrery_model::OrreryEvent;
use orrery_model::features::feature_enabled;
use orrery_protocol::envelope::NotificationMessage;
use orrery_protocol::subscriptions::SubscribeParams;
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION};
use orrery_server::subscriptions::{Subscription, SubscriptionOptions};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, methods_for, start_daemon};
use orrery_store::{EventFilter, EventRange, Stores, memory_stores};
use orrery_ui::memory_methods::memory_methods;
use orrery_ui::memory_model::MemoryModel;
use orrery_ui::peers_methods::{PeerSteer, PeersMethodSources, peers_methods};
use orrery_ui::peers_model::{PeerRunFacts, PeerRunLookup, PeersModel, PeersModelOptions, peers_model};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::unbounded_channel;

/// The event log and the artifacts, as the guard and a subscription read them.
pub struct Engine(Rc<Stores>);

#[async_trait(?Send)]
impl ResourceResolver for Engine {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let first = self.events_range(run_id, None, Some(1)).await?;
        Ok((first.first()).and_then(|created| RunFacts::of_first_event(&to_value(created))))
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, artifact_id: &str) -> Result<Option<String>> {
        let artifact = self.0.artifacts.get(artifact_id).await?;
        Ok(artifact.map(|artifact| artifact.produced_by.run_id))
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        false
    }
}

#[async_trait(?Send)]
impl SubscriptionSource for Engine {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>, run_id: Option<&str>) -> Attached {
        let filter = run_id.map(EventFilter::run).unwrap_or_default();
        self.0.events.subscribe(listener, filter)
    }

    async fn events_range(&self, run_id: &str, after: Option<i64>, limit: Option<i64>) -> Result<Vec<OrreryEvent>> {
        let range = EventRange {
            after,
            limit,
            ..EventRange::default()
        };
        self.0.events.read_range(run_id, range).await
    }
}

/// The `run` server.ts gives the peer model: from a run's first event.
fn run_lookup(engine: Rc<Engine>) -> PeerRunLookup {
    Rc::new(move |run_id| {
        let engine = engine.clone();
        Box::pin(async move {
            let facts = engine.run(&run_id).await?;
            Ok(facts.map(|facts| PeerRunFacts {
                parent_run_id: facts.parent_run_id,
            }))
        })
    })
}

/// What a test's daemon is made of.
pub struct World {
    pub stores: Rc<Stores>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub audit: Rc<MemoryAuditSink>,
}

/// What the daemon answers from besides `hello`.
#[derive(Default)]
pub struct Models {
    /// Not `--read-only`.
    pub control: bool,
    pub memory: Option<MemoryModel>,
    pub peers: Option<Rc<dyn orrery_core::peers::PeerService>>,
    pub steer: Option<PeerSteer>,
}

impl World {
    pub fn new() -> Self {
        World {
            stores: Rc::new(memory_stores(None)),
            credentials: Rc::new(CredentialStore::in_memory().unwrap()),
            ownership: OwnershipStore::in_memory(),
            audit: Rc::default(),
        }
    }

    pub fn engine(&self) -> Rc<Engine> {
        Rc::new(Engine(self.stores.clone()))
    }

    pub async fn issue(&self, principal: &str, preset: PresetName) -> Issued {
        issue(&self.credentials, principal, preset).await
    }

    /// A credential with these grants over every run.
    pub async fn granted(&self, principal: &str, permissions: &[Permission]) -> Issued {
        let options = IssueOptions {
            principal: principal.to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(unrestricted()),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap()
    }

    /// A run's `run.created`.
    pub async fn created(&self, run_id: &str, parent_run_id: Option<&str>) {
        let mut payload = json!({
            "workflowId": "team",
            "workflowVersion": "1",
            "workspace": { "hostId": "local", "cwd": "/work/peers", "repo": "peers", "branch": "main" },
            "vars": {},
        });
        if let Some(parent) = parent_run_id {
            payload["parentRunId"] = json!(parent);
        }
        let event = json!({ "type": "run.created", "runId": run_id, "payload": payload });
        self.stores.events.append(from_value(event).unwrap()).await.unwrap();
    }

    pub async fn serve(&self, models: Models) -> Daemon {
        let engine = self.engine();
        let sources = || {
            let mut capabilities = vec![DaemonCapability::RunsRead];
            capabilities.extend(models.control.then_some(DaemonCapability::RunsControl));
            let mut sources = MethodSources::new("test", capabilities);
            sources.source = Some(engine.clone());
            sources
        };
        let mut table = methods_for(&Rc::new(sources()));
        if let Some(memory) = &models.memory {
            table.extend(memory_methods(memory, models.control));
        }
        let service = models.peers.filter(|_| feature_enabled("peer-collaboration"));
        let peers = service.map(|service| peers_model(PeersModelOptions::new(service, run_lookup(engine.clone()))));
        if let Some(peers) = &peers {
            table.extend(peers_methods(PeersMethodSources {
                peers: peers.clone(),
                control: models.control,
                steer: models.steer,
                principals: None,
            }));
        }
        let auth = TokenAuthOptions {
            audit: Some(self.audit.clone()),
            ..TokenAuthOptions::new(self.credentials.clone(), self.ownership.clone(), engine.clone())
        };
        let mut options = DaemonOptions::new(sources(), DaemonAuthOptions::Token(auth));
        options.methods = Some(listing_itself(table));
        Daemon {
            handle: start_daemon(options).await.unwrap(),
            credentials: self.credentials.clone(),
            authorizer: Authorizer::new(AuthorizerOptions::new(engine.clone(), self.ownership.clone())),
            engine,
            memory: models.memory,
            peers,
        }
    }
}

pub async fn issue(credentials: &CredentialStore, principal: &str, preset: PresetName) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}

/// `{ workflows, runs: "owned" }`, with every workflow for `None`.
pub fn owned(workflows: Option<&[&str]>) -> ResourceScope {
    ResourceScope {
        workflows: workflows.map_or(Grant::All, |ids| {
            Grant::Only(ids.iter().map(|&id| id.to_owned()).collect())
        }),
        runs: RunScope::Owned,
        plans: None,
    }
}

/// `hello.methods` is the table's own keys, which `methods_for` answers for its own rows alone.
fn listing_itself(mut table: MethodTable) -> MethodTable {
    let methods = json!(table.keys().collect::<Vec<_>>());
    let hello = table["hello"].clone();
    let answering = Method::json(&hello.params.clone(), move |params, call| {
        let (answered, methods) = ((hello.handle)(params, call), methods.clone());
        async move {
            let mut answer = answered.await?;
            answer["methods"] = methods;
            Ok(answer)
        }
    });
    table.insert("hello".to_owned(), answering);
    table
}

/// The params of the frames of one method that reached a subscriber, in their order.
pub type Frames = Rc<RefCell<Vec<Json>>>;

pub struct Daemon {
    handle: DaemonHandle,
    credentials: Rc<CredentialStore>,
    authorizer: Rc<Authorizer>,
    engine: Rc<Engine>,
    memory: Option<MemoryModel>,
    peers: Option<PeersModel>,
}

impl Daemon {
    /// `POST /rpc` with one request, and the envelope it answers.
    pub async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        let request = json!({ "kind": "request", "id": 1, "method": method, "params": params });
        let body = stringify(&request);
        let (host, port) = (&self.handle.host, self.handle.port);
        let head = format!(
            "POST /rpc HTTP/1.1\r\nhost: {host}:{port}\r\nconnection: close\r\ncontent-type: application/json\r\nauthorization: Bearer {token}\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        let mut stream = TcpStream::connect((host.as_str(), port)).await.unwrap();
        stream
            .write_all(&[head.as_bytes(), body.as_bytes()].concat())
            .await
            .unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        let end = answer.windows(4).position(|bytes| bytes == b"\r\n\r\n").unwrap();
        parse_slice(&answer[end + 4..]).unwrap()
    }

    /// The result of a call that succeeds.
    #[track_caller]
    pub fn result(&self, token: &str, method: &str, params: Json) -> impl Future<Output = Json> {
        let caller = std::panic::Location::caller();
        let call = self.call(token, method, params);
        async move {
            let answer = call.await;
            assert_eq!(answer["ok"], true, "at {caller}: {}", answer["error"]);
            answer["result"].clone()
        }
    }

    /// What `hello` answers.
    pub async fn hello(&self, token: &str) -> Json {
        let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        self.result(token, "hello", params).await
    }

    /// The methods `hello` lists.
    pub async fn methods(&self, token: &str) -> Vec<String> {
        from_value(self.hello(token).await["methods"].clone()).unwrap()
    }

    /// A subscription of `token`'s; its frames of `method`, as they arrive. It lasts as long as the test.
    pub async fn listen(&self, token: &str, params: Json, method: &'static str) -> Frames {
        let params: SubscribeParams = from_value(params).unwrap();
        let who = self.credentials.authenticate(token).unwrap();
        let current = {
            let (credentials, id) = (self.credentials.clone(), who.credential_id.clone().unwrap());
            move || credentials.current(&id).ok()
        };
        let meta = RequestMeta::of(AuditTransport::Socket);
        let scope = self.authorizer.subscribe_scope(&who, params.run_id.as_deref(), &meta);
        let silent = scope.await.unwrap() == SubscribeScope::Silent;
        let (queue, mut messages) = unbounded_channel::<NotificationMessage>();
        let viewer = current.clone();
        let subscription = Subscription::new(SubscriptionOptions {
            id: "sub-1".to_owned(),
            params,
            source: self.engine.clone(),
            send: Rc::new(move |message| {
                let _ = queue.send(message);
            }),
            changes: (self.memory.iter())
                .map(|memory| {
                    let viewer = viewer.clone();
                    memory.changes_for(Rc::new(move || viewer().map(|principal| principal.actor())))
                })
                .collect(),
            peers: self.peers.as_ref().map(PeersModel::changes),
            live_inputs: None,
            batch_ms: None,
        });
        subscription.start().await.unwrap();
        let (frames, authorizer) = (Frames::default(), self.authorizer.clone());
        let arrived = frames.clone();
        // The gate is asynchronous, so frames queue behind one another rather than racing.
        orrery_base::spawn(async move {
            let _lasting = subscription;
            while let Some(message) = messages.recv().await {
                let Some(now) = current().filter(|_| !silent) else {
                    continue;
                };
                let params = message.params.unwrap_or_default();
                let passed = authorizer.project_notification(&now, &message.method, &params).await;
                if let Some(params) = passed.unwrap()
                    && message.method == method
                {
                    arrived.borrow_mut().push(params.into_owned());
                }
            }
        });
        frames
    }
}

/// A member of an answer that is a text.
#[track_caller]
pub fn text(value: &Json) -> &str {
    value.as_str().unwrap_or_else(|| panic!("{value} is not a text"))
}

/// The names of an object's members, sorted.
pub fn names(value: &Json) -> Vec<&str> {
    let mut names: Vec<_> = value.as_object().unwrap().keys().map(String::as_str).collect();
    names.sort_unstable();
    names
}
