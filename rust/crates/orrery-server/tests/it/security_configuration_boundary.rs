//! The bytes of the configuration and every commit of it need the authority the caller has now, on both
//! transports: from packages/daemon/test/security-configuration-boundary.test.ts. What the TypeScript holds
//! up by replacing a method of the model is held here at the file call the method makes.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use http::Method;
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::engine::EngineSource;
use orrery_auth::errors::auth_forbidden;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::private_file::write_private_file;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, Permission};
use orrery_base::{Json, json, system_clock};
use orrery_config::{Check, ConfigModel, ConfigModelOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::reads::ActiveGenerations;
use orrery_core::config::parse_orrery_config;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::errors::wire_error;
use orrery_reads::ReadModel;
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::memory_stores;
use orrery_sys::crypto::sha256_hex as sha256;
use orrery_sys::fs::faults;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::support::{Arrived, Client, fetch, request, run};
use crate::world::bare_engine;

const SECRET: &str = "legacy-config-secret-5bfe";
const CANARY: &str = "private-diagnostics-canary";
const SIDECAR: &str = "{\"version\":1,\"agents\":{}}\n";
const RULED: &str = r#"{"version":1,"agents":{"worker":{"rules":[{"match":{"kind":"execute"},"decision":"allow"}]}}}"#;
const READ_AND_WRITE: [Permission; 2] = [Permission::ConfigRead, Permission::ConfigWrite];

/// How long anything may take that has to come.
const PATIENCE: Duration = Duration::from_secs(10);

fn text() -> String {
    format!("# Retain this comment\nagents: [{{id: worker, command: synthetic, env: {{API_TOKEN: {SECRET}}}}}]\n")
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Transport {
    Http,
    Socket,
}

const TRANSPORTS: [Transport; 2] = [Transport::Http, Transport::Socket];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Document {
    Config,
    Permissions,
}

const DOCUMENTS: [Document; 2] = [Document::Config, Document::Permissions];

impl Document {
    fn file(self) -> &'static str {
        match self {
            Document::Config => "orrery.config.yaml",
            Document::Permissions => "orrery.permissions.json",
        }
    }

    fn text(self) -> String {
        match self {
            Document::Config => text(),
            Document::Permissions => SIDECAR.to_owned(),
        }
    }

    /// The parameters of a save that nothing but its caller's authority is against.
    fn save(self) -> Json {
        match self {
            Document::Config => json!({
                "document": "config",
                "expectedRevision": sha256(self.text()),
                "patch": [{ "path": "roles", "value": {} }],
            }),
            Document::Permissions => json!({
                "document": "permissions",
                "expectedRevision": sha256(self.text()),
                "text": RULED,
            }),
        }
    }
}

/// What stops at a point until the test lets it go on.
struct Barrier {
    entered: oneshot::Receiver<()>,
    resume: mpsc::Sender<()>,
    _hook: faults::Guard,
}

/// Holds up the first `syscall` on a file whose path `held` accepts. A file is closed after it was read or
/// written, so whoever is held at a `close` has the bytes already.
fn hold(syscall: &'static str, held: impl Fn(&str) -> bool + Send + Sync + 'static) -> Barrier {
    let (enter, entered) = oneshot::channel();
    let (resume, resumed) = mpsc::channel();
    let once = Mutex::new(Some((enter, resumed)));
    let hook = faults::on(move |call| {
        if call.syscall == syscall && held(call.path) {
            let first = once.lock().unwrap().take();
            if let Some((enter, resumed)) = first {
                enter.send(()).unwrap();
                resumed.recv_timeout(PATIENCE).expect("nobody let the file call go on");
            }
        }
        None
    });
    Barrier {
        entered,
        resume,
        _hook: hook,
    }
}

impl Barrier {
    /// Does `meanwhile` while the file call waits.
    async fn meanwhile(self, meanwhile: impl Future<Output = ()>) {
        timeout(PATIENCE, self.entered)
            .await
            .expect("the file call never came")
            .unwrap();
        meanwhile.await;
        self.resume.send(()).unwrap();
    }
}

/// The load of the next candidate's assets, when a test holds it up.
type HeldLoad = Rc<RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>>;

struct Fixture {
    dir: TempDir,
    model: Rc<ConfigModel>,
    generations: Rc<ConfigurationGenerations>,
    loading: HeldLoad,
    credentials: Rc<CredentialStore>,
    issued: Issued,
    audit: Rc<MemoryAuditSink>,
    daemon: DaemonHandle,
}

impl Fixture {
    async fn new(permissions: &[Permission]) -> Fixture {
        let dir = tempfile::Builder::new()
            .prefix("orrery-config-authority-")
            .tempdir()
            .unwrap();
        for document in DOCUMENTS {
            std::fs::write(dir.path().join(document.file()), document.text()).unwrap();
        }
        let stores = memory_stores(None);
        let engine = bare_engine(stores.clone(), system_clock());
        let admission: Rc<dyn Orchestrator> = engine.clone();
        let loading = HeldLoad::default();
        let held = loading.clone();
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: Rc::new(move |_| {
                let held = held.take();
                Box::pin(async move {
                    if let Some((enter, resumed)) = held {
                        enter.send(()).unwrap();
                        resumed.await.unwrap();
                    }
                    Ok(GenerationAssets::default())
                })
            }),
            admission: Rc::new(Rc::downgrade(&admission) as Weak<dyn Orchestrator>),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let config = json!({
            "agents": [{ "id": "worker", "command": "synthetic", "env": { "API_TOKEN": SECRET } }],
        });
        let config = parse_orrery_config(&config).unwrap();
        let generations = ConfigurationGenerations::boot(options, &config, &sha256(text()), None).await;
        let generations = Rc::new(generations.unwrap());
        let model = ConfigModel::new(ConfigModelOptions {
            config_dir: dir.path().to_str().unwrap().to_owned(),
            generations: Some(Rc::new(ActiveGenerations(generations.clone()))),
            config_file: None,
            permissions_file: None,
            clock: None,
        });

        let credentials = Rc::new(CredentialStore::open(dir.path().join("credentials.json")).unwrap());
        let issued = credentials.issue(IssueOptions {
            principal: "configuration-editor".to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(serde_json::from_value(json!({ "workflows": "*", "runs": "all" })).unwrap()),
            ..IssueOptions::default()
        });
        let issued = issued.await.unwrap();
        let audit = Rc::new(MemoryAuditSink::default());
        let control: Rc<dyn OrchestratorControl> = engine;
        let source = EngineSource::new(control.clone());
        let reads = Rc::new(ReadModel::new(control.clone(), None));
        let sources = MethodSources {
            config: Some(model.clone()),
            reads: Some(reads.clone()),
            source: Some(source.clone()),
            control: Some(Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator: control,
                reads,
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            }))),
            ..MethodSources::new("configuration-authority-test", vec![])
        };
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            // A connection is not looked at again by itself, which would end it: what refuses is the call.
            revalidate_ms: Some(600_000),
            ..TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), source)
        });
        Fixture {
            daemon: start_daemon(DaemonOptions::new(sources, auth)).await.unwrap(),
            dir,
            model,
            generations,
            loading,
            credentials,
            issued,
            audit,
        }
    }

    async fn caller(&self, transport: Transport) -> Caller<'_> {
        let socket = match transport {
            Transport::Http => None,
            Transport::Socket => Some(Client::open_as(&self.daemon, &self.issued.token).await),
        };
        Caller {
            fixture: self,
            socket,
            answers: Vec::new(),
        }
    }

    fn path(&self, document: Document) -> PathBuf {
        self.dir.path().join(document.file())
    }

    fn on_disk(&self, document: Document) -> String {
        std::fs::read_to_string(self.path(document)).unwrap()
    }

    /// Whether a file is there that a save has written and not yet put in place.
    fn staged(&self) -> bool {
        staged(self.dir.path())
    }

    /// Counts the changes that the model tells of.
    fn changes(&self) -> Rc<Cell<usize>> {
        let count = Rc::new(Cell::new(0));
        let told = count.clone();
        // The model keeps the listener for as long as the test needs it.
        std::mem::forget(self.model.on_change(move |_| told.set(told.get() + 1)));
        count
    }

    /// Writes other grants into the file of the credentials, as another process does.
    fn grant_only(&self, permissions: &[&str]) {
        let file = self.dir.path().join("credentials.json");
        let mut records = parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let all = records["credentials"].as_array_mut().unwrap();
        let ours = all
            .iter_mut()
            .find(|record| record["id"] == json!(self.issued.credential.id));
        ours.unwrap()["permissions"] = json!(permissions);
        write_private_file(&file, &(stringify(&records) + "\n")).unwrap();
    }

    async fn revoke(&self) {
        assert!(self.credentials.revoke(&self.issued.credential.id).await.unwrap());
    }

    /// Waits until the audit log has the end of a call, which may come after its answer.
    async fn finished(&self, operation: &str) {
        let recorded = || {
            let records = self.audit.records.borrow();
            records
                .iter()
                .any(|record| record.operation.as_deref() == Some(operation))
        };
        let wait = async {
            while !recorded() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        timeout(PATIENCE, wait).await.expect("the call never ended");
    }

    fn audited(&self) -> String {
        stringify(&to_value(&*self.audit.records.borrow()))
    }
}

fn staged(dir: &Path) -> bool {
    let mut names = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name());
    names.any(|name| name.to_str().unwrap().ends_with(".tmp"))
}

/// The holder of the credential, over one transport.
struct Caller<'a> {
    fixture: &'a Fixture,
    socket: Option<Client>,
    answers: Vec<Json>,
}

impl Caller<'_> {
    async fn call(&mut self, method: &str, params: Json) -> Json {
        timeout(PATIENCE, self.ask(method, params)).await.expect("no answer")
    }

    async fn ask(&mut self, method: &str, params: Json) -> Json {
        let id = self.answers.len();
        let envelope = stringify(&request(id, method, params));
        let answer = match &mut self.socket {
            None => {
                let bearer = format!("Bearer {}", self.fixture.issued.token);
                let headers = [("content-type", "application/json"), ("authorization", bearer.as_str())];
                let answered = fetch(&self.fixture.daemon, Method::POST, "/rpc", &headers, &envelope);
                answered.await.json()
            }
            Some(client) => {
                client.send(envelope.into()).await;
                loop {
                    match client.next().await {
                        Arrived::Response(answer) => break answer,
                        Arrived::Notification => {}
                        Arrived::Closed(frame) => panic!("closed: {frame:?}"),
                    }
                }
            }
        };
        assert_eq!(answer["id"], json!(id));
        self.answers.push(answer.clone());
        answer
    }

    /// Everything that came from the daemon.
    fn heard(&self) -> String {
        let frames = self.socket.as_ref().map_or(&[][..], |client| &client.frames);
        stringify(&json!([self.answers, frames]))
    }

    fn assert_told_no_secret(&self) {
        assert!(!self.heard().contains(SECRET));
    }
}

fn code(answer: &Json) -> &str {
    assert_eq!(answer["ok"], json!(false), "{}", stringify(answer));
    answer["error"]["code"].as_str().unwrap()
}

#[test]
fn every_form_of_a_save_needs_to_read_before_it_looks_at_anything() {
    run(async {
        for transport in TRANSPORTS {
            let fixture = Fixture::new(&[Permission::ConfigWrite]).await;
            let mut caller = fixture.caller(transport).await;
            let (config, sidecar) = (sha256(text()), sha256(SIDECAR));
            for params in [
                json!({ "document": "config", "expectedRevision": config, "patch": [], "validateOnly": true }),
                json!({ "document": "config", "expectedRevision": config, "text": text(), "validateOnly": true }),
                json!({ "document": "config", "expectedRevision": config, "edits": [], "validateOnly": true }),
                json!({ "document": "permissions", "expectedRevision": sidecar, "patch": [], "validateOnly": true }),
                json!({ "malformed": CANARY }),
            ] {
                let answer = caller.call("config.set", params).await;
                assert_eq!(code(&answer), "AUTH_FORBIDDEN");
                assert_eq!(answer["error"]["message"], json!("not permitted"));
            }
            let hello = json!({ "client": "configuration-test", "protocol": PROTOCOL_VERSION });
            let hello = caller.call("hello", hello).await;
            assert_eq!(hello["ok"], json!(true));
            let methods = hello["result"]["methods"].as_array().unwrap();
            assert!(!methods.contains(&json!("config.set")));
            assert!(methods.contains(&json!("config.apply")));
            assert_eq!(fixture.on_disk(Document::Config), text());
            caller.assert_told_no_secret();
            assert!(!caller.heard().contains(CANARY));
            assert!(!fixture.audited().contains(SECRET));
            assert!(!fixture.audited().contains(CANARY));
            fixture.daemon.close().await.unwrap();
        }
    });
}

/// How the caller loses its authority.
#[derive(Clone, Copy, Debug)]
enum Loss {
    Revoked,
    /// Its credential has only these permissions left.
    Left(&'static [&'static str]),
}

/// When a save is held up.
#[derive(Clone, Copy, Debug)]
enum Moment {
    /// It has read the document it is about to change.
    Read,
    /// It has written the new text beside the document.
    Staged,
}

async fn refuse_a_save(transport: Transport, document: Document, moment: Moment, loss: Loss) {
    let case = format!("{transport:?} {document:?} {moment:?} {loss:?}");
    let fixture = Fixture::new(&READ_AND_WRITE).await;
    let changes = fixture.changes();
    let mut caller = fixture.caller(transport).await;
    let path = fixture.path(document).to_str().unwrap().to_owned();
    let held = hold("close", move |closed| match moment {
        Moment::Read => closed == path,
        Moment::Staged => closed.strip_prefix(&path).is_some_and(|rest| rest.ends_with(".tmp")),
    });
    let lose = held.meanwhile(async {
        assert_eq!(fixture.staged(), matches!(moment, Moment::Staged), "{case}");
        match loss {
            Loss::Revoked => fixture.revoke().await,
            Loss::Left(permissions) => fixture.grant_only(permissions),
        }
    });
    let (answer, ()) = tokio::join!(caller.call("config.set", document.save()), lose);
    let expected = match loss {
        Loss::Revoked => "AUTH_INVALID",
        Loss::Left(_) => "AUTH_FORBIDDEN",
    };
    assert_eq!(code(&answer), expected, "{case}");
    fixture.finished("config.set").await;
    assert_eq!(fixture.on_disk(document), document.text(), "{case}");
    assert_eq!(changes.get(), 0, "{case}");
    assert!(!fixture.staged(), "{case}");
    caller.assert_told_no_secret();
    fixture.daemon.close().await.unwrap();
}

#[test]
fn a_save_is_refused_when_its_caller_loses_the_authority_meanwhile() {
    run(async {
        for transport in TRANSPORTS {
            for document in DOCUMENTS {
                for moment in [Moment::Read, Moment::Staged] {
                    for loss in [
                        Loss::Revoked,
                        Loss::Left(&["config.read"]),
                        Loss::Left(&["config.write"]),
                    ] {
                        refuse_a_save(transport, document, moment, loss).await;
                    }
                }
            }
        }
    });
}

#[test]
fn a_read_is_withheld_when_its_caller_is_revoked_while_the_sidecar_is_read() {
    run(async {
        for transport in TRANSPORTS {
            let fixture = Fixture::new(&READ_AND_WRITE).await;
            let mut caller = fixture.caller(transport).await;
            let path = fixture.path(Document::Permissions).to_str().unwrap().to_owned();
            let held = hold("close", move |closed| closed == path);
            let (answer, ()) = tokio::join!(
                caller.call("config.get", json!({})),
                held.meanwhile(async { fixture.revoke().await }),
            );
            assert_eq!(code(&answer), "AUTH_INVALID");
            if let Some(client) = &mut caller.socket {
                // The next request ends the connection, and nothing else comes before that.
                client
                    .send(stringify(&request(1, "config.get", json!({}))).into())
                    .await;
                assert_eq!(client.closed().await, Some(4401));
                assert_eq!(client.frames.len(), 1);
            }
            caller.assert_told_no_secret();
            fixture.daemon.close().await.unwrap();
        }
    });
}

#[test]
fn an_apply_is_refused_when_its_caller_is_revoked_while_the_candidate_loads() {
    run(async {
        for transport in TRANSPORTS {
            let fixture = Fixture::new(&READ_AND_WRITE).await;
            let mut caller = fixture.caller(transport).await;
            let current = fixture.generations.current();
            let candidate = text() + "roles: {}\n";
            std::fs::write(fixture.path(Document::Config), &candidate).unwrap();
            let (enter, entered) = oneshot::channel();
            let (resume, resumed) = oneshot::channel();
            fixture.loading.replace(Some((enter, resumed)));
            let params = json!({
                "expectedRevision": sha256(&candidate),
                "expectedGeneration": current.snapshot.id,
            });
            let (answer, ()) = tokio::join!(caller.call("config.apply", params), async {
                timeout(PATIENCE, entered)
                    .await
                    .expect("the candidate was never loaded")
                    .unwrap();
                fixture.revoke().await;
                resume.send(()).unwrap();
            });
            assert_eq!(code(&answer), "AUTH_INVALID");
            fixture.finished("config.apply").await;
            assert!(Rc::ptr_eq(&fixture.generations.current(), &current));
            caller.assert_told_no_secret();
            fixture.daemon.close().await.unwrap();
        }
    });
}

#[test]
fn a_save_keeps_the_credentials_that_it_does_not_touch_and_applies_nothing() {
    run(async {
        for transport in TRANSPORTS {
            let fixture = Fixture::new(&READ_AND_WRITE).await;
            let mut caller = fixture.caller(transport).await;
            let current = fixture.generations.current();
            let answer = caller.call("config.set", Document::Config.save()).await;
            assert_eq!(answer["ok"], json!(true));
            assert_eq!(answer["result"]["written"], json!(true));
            let saved = fixture.on_disk(Document::Config);
            assert!(saved.contains(&format!("API_TOKEN: {SECRET}")), "{saved}");
            assert!(saved.contains("# Retain this comment"), "{saved}");
            assert!(Rc::ptr_eq(&fixture.generations.current(), &current));
            let audited = parse(&fixture.audited()).unwrap();
            let audited: Vec<Json> = audited
                .as_array()
                .unwrap()
                .iter()
                .map(|record| json!([record["actor"]["principal"], record["operation"], record["outcome"]]))
                .collect();
            assert_eq!(audited, [json!(["configuration-editor", "config.set", "succeeded"])]);
            assert!(!fixture.audited().contains(SECRET));
            fixture.daemon.close().await.unwrap();
        }
    });
}

#[test]
fn an_apply_needs_only_to_write_because_it_answers_no_bytes_of_the_document() {
    run(async {
        for transport in TRANSPORTS {
            let fixture = Fixture::new(&[Permission::ConfigWrite]).await;
            let mut caller = fixture.caller(transport).await;
            let params = json!({
                "expectedRevision": sha256(text()),
                "expectedGeneration": fixture.generations.current().snapshot.id,
                "validateOnly": true,
            });
            let answer = caller.call("config.apply", params).await;
            assert_eq!(answer["ok"], json!(true));
            assert_eq!(answer["result"]["outcome"], json!("validated"));
            caller.assert_told_no_secret();
            fixture.daemon.close().await.unwrap();
        }
    });
}

#[test]
fn authority_is_checked_after_the_bytes_are_staged_and_a_refusal_removes_them() {
    run(async {
        for document in DOCUMENTS {
            let fixture = Fixture::new(&READ_AND_WRITE).await;
            let changes = fixture.changes();
            let seen = Rc::new(Cell::new(false));
            let (dir, noted) = (fixture.dir.path().to_owned(), seen.clone());
            let authorize: Check = Rc::new(move || {
                let staged = staged(&dir);
                noted.set(noted.get() || staged);
                Box::pin(async move { if staged { Err(auth_forbidden()) } else { Ok(()) } })
            });
            let params = from_value(document.save()).unwrap();
            let refused = fixture.model.set(params, Some(authorize), None).await.unwrap_err();
            assert_eq!(wire_error(&refused).code.as_str(), "AUTH_FORBIDDEN");
            assert!(seen.get());
            assert_eq!(fixture.on_disk(document), document.text());
            assert!(!fixture.staged());
            assert_eq!(changes.get(), 0);
            fixture.daemon.close().await.unwrap();
        }
    });
}
