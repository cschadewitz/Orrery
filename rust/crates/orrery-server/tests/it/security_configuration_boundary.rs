//! `packages/daemon/test/security-configuration-boundary.test.ts`: raw editor reads and configuration
//! commits retain current authority on both real transports.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, Issued};
use orrery_auth::errors::auth_forbidden;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, Method};
use orrery_base::{Clock, FakeClock, Json, Promise, json};
use orrery_config::{Check, ConfigModel, ConfigModelOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::reads::ActiveGenerations;
use orrery_core::config::parse_orrery_config;
use orrery_core::util::hash::sha256;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_protocol::{PROTOCOL_VERSION, ProtocolFault};
use orrery_reads::ReadModel;
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, methods_for, start_daemon};
use orrery_store::memory_stores;
use orrery_sys::fs::faults;
use orrery_testkit::{assert_includes, until};
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::Message;

use crate::security_harness::{empty_engine, issue_only, rewrite_credential};
use crate::support::{Arrived, Client, request, rpc_as, run};

const SECRET: &str = "legacy-config-secret-5bfe";
const SIDECAR: &str = "{\"version\":1,\"agents\":{}}\n";
/// A sidecar with one standing grant.
const GRANTED: &str =
    r#"{"version":1,"agents":{"worker":{"rules":[{"match":{"kind":"execute"},"decision":"allow"}]}}}"#;

fn text() -> String {
    format!("# Retain this comment\nagents: [{{id: worker, command: synthetic, env: {{API_TOKEN: {SECRET}}}}}]\n")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transport {
    Http,
    Socket,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Document {
    Config,
    Permissions,
}

impl Document {
    fn name(self) -> &'static str {
        match self {
            Document::Config => "config",
            Document::Permissions => "permissions",
        }
    }

    fn file(self) -> &'static str {
        match self {
            Document::Config => "orrery.config.yaml",
            Document::Permissions => "orrery.permissions.json",
        }
    }

    /// What the fixture writes there.
    fn before(self) -> String {
        match self {
            Document::Config => text(),
            Document::Permissions => SIDECAR.to_owned(),
        }
    }

    /// The params of a save that a caller with the authority may make.
    fn save(self) -> Json {
        let mut params = json!({ "document": self.name(), "expectedRevision": sha256(&self.before()) });
        match self {
            Document::Config => params["patch"] = json!([{ "path": "roles", "value": {} }]),
            Document::Permissions => params["text"] = json!(GRANTED),
        }
        params
    }
}

/// Holds every read of one file once it has the bytes, until it is let go.
struct HeldRead {
    entered: Arc<AtomicBool>,
    resumed: Arc<(Mutex<bool>, Condvar)>,
    _hook: faults::Guard,
}

impl HeldRead {
    fn of(file: PathBuf) -> Self {
        let entered = Arc::new(AtomicBool::new(false));
        let resumed = Arc::new((Mutex::new(false), Condvar::new()));
        let hook = {
            let (entered, resumed) = (entered.clone(), resumed.clone());
            // On the thread that reads the file, which is not the test's.
            faults::on(move |call| {
                if call.syscall == "close" && file == *call.path {
                    entered.store(true, Ordering::SeqCst);
                    let (resumed, changed) = &*resumed;
                    drop(
                        changed
                            .wait_while(resumed.lock().unwrap(), |resumed| !*resumed)
                            .unwrap(),
                    );
                }
                None
            })
        };
        HeldRead {
            entered,
            resumed,
            _hook: hook,
        }
    }

    async fn entered(&self) {
        until(|| self.entered.load(Ordering::SeqCst)).await;
    }

    fn resume(&self) {
        *self.resumed.0.lock().unwrap() = true;
        self.resumed.1.notify_all();
    }
}

/// A test that fails must not leave the reading thread behind: the runtime waits for it.
impl Drop for HeldRead {
    fn drop(&mut self) {
        self.resume();
    }
}

struct Fixture {
    dir: TempDir,
    model: Rc<ConfigModel>,
    generations: Rc<ConfigurationGenerations>,
    /// What the next load of a candidate's assets reports to and waits for.
    loading: Rc<RefCell<Option<(Rc<Cell<bool>>, Promise<()>)>>>,
    daemon: Rc<DaemonHandle>,
    issued: Issued,
    credentials: Rc<CredentialStore>,
    audit: Rc<MemoryAuditSink>,
    /// The methods of the configuration model that ran to their end, whatever became of their caller.
    finished: Rc<RefCell<Vec<&'static str>>>,
    socket: Option<Rc<tokio::sync::Mutex<Client>>>,
    replies: Rc<RefCell<Vec<Json>>>,
    next: Cell<i64>,
}

impl Fixture {
    async fn new(transport: Transport) -> Self {
        Self::with(transport, &[Permission::ConfigRead, Permission::ConfigWrite]).await
    }

    async fn with(transport: Transport, permissions: &[Permission]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for document in [Document::Config, Document::Permissions] {
            std::fs::write(dir.path().join(document.file()), document.before()).unwrap();
        }
        let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
        let stores = memory_stores(Some(clock.clone()));
        let orchestrator = empty_engine(stores.clone(), clock);
        let loading = Rc::<RefCell<Option<(Rc<Cell<bool>>, Promise<()>)>>>::default();
        let admission: Weak<dyn Orchestrator> =
            Rc::<orrery_engine::orchestrator::Orchestrator>::downgrade(&orchestrator);
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: {
                let loading = loading.clone();
                Rc::new(move |_| {
                    let held = loading.take();
                    Box::pin(async move {
                        if let Some((entered, resume)) = held {
                            entered.set(true);
                            resume.await;
                        }
                        Ok(GenerationAssets::default())
                    })
                })
            },
            admission: Rc::new(admission),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let agent = json!({ "id": "worker", "command": "synthetic", "env": { "API_TOKEN": SECRET } });
        let config = parse_orrery_config(&json!({ "agents": [agent] })).unwrap();
        let revision = sha256(&text());
        let generations = ConfigurationGenerations::boot(options, &config, &revision, None).await;
        let generations = Rc::new(generations.unwrap());
        let model = ConfigModel::new(ConfigModelOptions {
            config_dir: dir.path().to_str().unwrap().to_owned(),
            generations: Some(Rc::new(ActiveGenerations(generations.clone()))),
            ..ConfigModelOptions::default()
        });

        let orchestrator: Rc<dyn OrchestratorControl> = orchestrator;
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let engine = EngineSource::new(orchestrator.clone());
        let credentials = CredentialStore::open(dir.path().join("credentials.json")).unwrap();
        let credentials = Rc::new(credentials);
        let issued = issue_only(&credentials, "configuration-editor", permissions, RunScope::All).await;
        let audit = Rc::<MemoryAuditSink>::default();
        let control = Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator,
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        }));
        let sources = || {
            let mut sources = MethodSources::new("configuration-authority-test", vec![]);
            sources.config = Some(model.clone());
            sources.reads = Some(reads.clone());
            sources.control = Some(control.clone());
            sources.source = Some(engine.clone());
            sources
        };
        // The daemon's own table, with a note of each call of the model that came to its end.
        let finished = Rc::<RefCell<Vec<&'static str>>>::default();
        let mut methods = methods_for(&Rc::new(sources()));
        for name in ["config.get", "config.set", "config.apply"] {
            let (own, finished) = (methods[name].clone(), finished.clone());
            let watched = Method::json(&own.params.clone(), move |params, ctx| {
                let (answer, finished) = ((own.handle)(params, ctx), finished.clone());
                async move {
                    let answer = answer.await;
                    finished.borrow_mut().push(name);
                    answer
                }
            });
            methods.insert(name.to_owned(), watched);
        }
        let auth = TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), engine.clone())
        };
        let mut options = DaemonOptions::new(sources(), DaemonAuthOptions::Token(auth));
        options.methods = Some(methods);
        let daemon = Rc::new(start_daemon(options).await.unwrap());
        let socket = match transport {
            Transport::Http => None,
            Transport::Socket => {
                let bearer = format!("Bearer {}", issued.token);
                let headers = [
                    ("authorization", bearer.as_str()),
                    ("sec-websocket-protocol", "orrery.v1"),
                ];
                let client = Client::open_with(&daemon, &headers).await;
                Some(Rc::new(tokio::sync::Mutex::new(client)))
            }
        };
        Fixture {
            dir,
            model,
            generations,
            loading,
            daemon,
            issued,
            credentials,
            audit,
            finished,
            socket,
            replies: Rc::default(),
            next: Cell::new(1),
        }
    }

    /// Sends a request now. A connection that closes before the answer is the socket's `AUTH_INVALID`.
    fn call(&self, method: &str, params: Json) -> Promise<Json> {
        let id = self.next.replace(self.next.get() + 1);
        let request = request(id, method, params);
        let (daemon, token) = (self.daemon.clone(), self.issued.token.clone());
        let (socket, replies) = (self.socket.clone(), self.replies.clone());
        Promise::spawn(async move {
            let Some(socket) = socket else {
                let reply = rpc_as(&daemon, &token, &request).await;
                replies.borrow_mut().push(reply.clone());
                return reply;
            };
            let mut client = socket.lock().await;
            client.send(Message::text(stringify(&request))).await;
            loop {
                match client.soon().await {
                    Arrived::Response(reply) => {
                        assert_eq!(reply["id"], json!(id));
                        return reply;
                    }
                    Arrived::Notification => {}
                    Arrived::Closed(_) => {
                        let error = json!({ "code": "AUTH_INVALID", "message": "invalid credentials" });
                        return json!({ "ok": false, "error": error });
                    }
                }
            }
        })
    }

    async fn finished(&self, method: &str) {
        until(|| self.finished.borrow().contains(&method)).await;
    }

    /// Everything that was sent to the client.
    async fn frames(&self) -> String {
        let mut frames = self.replies.borrow().clone();
        if let Some(socket) = &self.socket {
            frames.extend(socket.lock().await.frames.iter().cloned());
        }
        stringify(&to_value(&frames))
    }

    async fn assert_no_secret_sent(&self) {
        assert!(!self.frames().await.contains(SECRET));
    }

    fn audited(&self) -> Json {
        to_value(&self.audit.records.borrow().iter().map(to_value).collect::<Vec<_>>())
    }

    fn on_disk(&self, document: Document) -> String {
        std::fs::read_to_string(self.dir.path().join(document.file())).unwrap()
    }

    fn staged(&self) -> Vec<String> {
        staged_in(&self.dir.path().to_owned())
    }

    /// Counts the changes that the model announces from now on.
    fn changes(&self) -> (Rc<Cell<usize>>, orrery_base::Subscription) {
        let changes = Rc::<Cell<usize>>::default();
        let seen = changes.clone();
        (changes, self.model.on_change(move |_| seen.set(seen.get() + 1)))
    }

    async fn close(&self) {
        self.daemon.close().await.unwrap();
    }
}

/// The files that an atomic write leaves until it renames them.
fn staged_in(dir: &PathBuf) -> Vec<String> {
    let names = std::fs::read_dir(dir).unwrap();
    let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    names.filter(|name| name.ends_with(".tmp")).collect()
}

/// Every form of `config.set`, before discovery or diagnostics.
async fn requires_raw_read_authority(transport: Transport) {
    let f = Fixture::with(transport, &[Permission::ConfigWrite]).await;
    let form = |document: Document, field: &str, value: Json| {
        let mut params = json!({
            "document": document.name(),
            "expectedRevision": sha256(&document.before()),
            "validateOnly": true,
        });
        params[field] = value;
        params
    };
    for params in [
        form(Document::Config, "patch", json!([])),
        form(Document::Config, "text", json!(text())),
        form(Document::Config, "edits", json!([])),
        form(Document::Permissions, "patch", json!([])),
        json!({ "malformed": "private-diagnostics-canary" }),
    ] {
        let refused = json!({ "ok": false, "error": { "code": "AUTH_FORBIDDEN", "message": "not permitted" } });
        assert_includes(&f.call("config.set", params).await, refused);
    }
    let hello = json!({ "client": "configuration-test", "protocol": PROTOCOL_VERSION });
    let hello = f.call("hello", hello).await;
    assert_eq!(hello["ok"], json!(true));
    let methods = hello["result"]["methods"].as_array().unwrap();
    assert!(!methods.contains(&json!("config.set")));
    assert!(methods.contains(&json!("config.apply")));
    assert_eq!(f.on_disk(Document::Config), text());
    f.assert_no_secret_sent().await;
    let audited = stringify(&f.audited());
    assert!(!audited.contains("legacy-config-secret") && !audited.contains("private-diagnostics-canary"));
    f.close().await;
}

#[test]
fn requires_raw_read_authority_for_every_config_set_form_over_http() {
    run(requires_raw_read_authority(Transport::Http));
}

#[test]
fn requires_raw_read_authority_for_every_config_set_form_over_a_socket() {
    run(requires_raw_read_authority(Transport::Socket));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Revoked,
    ReducedGrants,
}

/// With no commit and no acknowledgement.
async fn refuses_a_save_after_a_change_of_authority(transport: Transport, document: Document, change: Change) {
    let f = Fixture::new(transport).await;
    let held = HeldRead::of(f.dir.path().join(document.file()));
    let (changed, _listening) = f.changes();
    let pending = f.call("config.set", document.save());
    held.entered().await;
    let id = &f.issued.credential.id;
    match change {
        Change::Revoked => {
            f.credentials.revoke(id).await.unwrap();
        }
        Change::ReducedGrants => {
            let file = f.dir.path().join("credentials.json");
            rewrite_credential(&file, id, |record| record["permissions"] = json!(["config.read"]));
        }
    }
    held.resume();
    let code = match change {
        Change::Revoked => "AUTH_INVALID",
        Change::ReducedGrants => "AUTH_FORBIDDEN",
    };
    assert_includes(&pending.await, json!({ "ok": false, "error": { "code": code } }));
    f.finished("config.set").await;
    assert_eq!(f.on_disk(document), document.before());
    assert_eq!(changed.get(), 0);
    assert_eq!(f.staged(), [""; 0]);
    f.assert_no_secret_sent().await;
    f.close().await;
}

mod refuses_a_save_after_a_change_of_authority_during_its_disk_read {
    use super::Change::{ReducedGrants, Revoked};
    use super::Document::{Config, Permissions};
    use super::Transport::{Http, Socket};
    use super::{refuses_a_save_after_a_change_of_authority as refuses, run};

    #[test]
    fn config_and_revoked_over_http() {
        run(refuses(Http, Config, Revoked));
    }

    #[test]
    fn config_and_reduced_grants_over_http() {
        run(refuses(Http, Config, ReducedGrants));
    }

    #[test]
    fn permissions_and_revoked_over_http() {
        run(refuses(Http, Permissions, Revoked));
    }

    #[test]
    fn permissions_and_reduced_grants_over_http() {
        run(refuses(Http, Permissions, ReducedGrants));
    }

    #[test]
    fn config_and_revoked_over_a_socket() {
        run(refuses(Socket, Config, Revoked));
    }

    #[test]
    fn config_and_reduced_grants_over_a_socket() {
        run(refuses(Socket, Config, ReducedGrants));
    }

    #[test]
    fn permissions_and_revoked_over_a_socket() {
        run(refuses(Socket, Permissions, Revoked));
    }

    #[test]
    fn permissions_and_reduced_grants_over_a_socket() {
        run(refuses(Socket, Permissions, ReducedGrants));
    }
}

async fn withholds_a_raw_read(transport: Transport) {
    let f = Fixture::new(transport).await;
    let held = HeldRead::of(f.dir.path().join(Document::Permissions.file()));
    let pending = f.call("config.get", json!({}));
    held.entered().await;
    f.credentials.revoke(&f.issued.credential.id).await.unwrap();
    held.resume();
    let invalid = json!({ "ok": false, "error": { "code": "AUTH_INVALID" } });
    assert_includes(&pending.await, invalid);
    f.finished("config.get").await;
    f.assert_no_secret_sent().await;
    f.close().await;
}

#[test]
fn withholds_a_raw_read_revoked_while_reading_the_sidecar_over_http() {
    run(withholds_a_raw_read(Transport::Http));
}

#[test]
fn withholds_a_raw_read_revoked_while_reading_the_sidecar_over_a_socket() {
    run(withholds_a_raw_read(Transport::Socket));
}

async fn rechecks_apply(transport: Transport) {
    let f = Fixture::new(transport).await;
    let current = f.generations.current();
    let candidate = text() + "roles: {}\n";
    std::fs::write(f.dir.path().join(Document::Config.file()), &candidate).unwrap();
    let entered = Rc::<Cell<bool>>::default();
    let (resumed, resume) = Promise::with_resolver();
    f.loading.replace(Some((entered.clone(), resumed)));
    let params = json!({
        "expectedRevision": sha256(&candidate),
        "expectedGeneration": current.snapshot.id,
    });
    let pending = f.call("config.apply", params);
    until(|| entered.get()).await;
    f.credentials.revoke(&f.issued.credential.id).await.unwrap();
    resume.resolve(());
    let invalid = json!({ "ok": false, "error": { "code": "AUTH_INVALID" } });
    assert_includes(&pending.await, invalid);
    f.finished("config.apply").await;
    assert!(Rc::ptr_eq(&f.generations.current(), &current));
    f.assert_no_secret_sent().await;
    f.close().await;
}

#[test]
fn rechecks_apply_after_candidate_loading_and_refuses_activation_on_revocation_over_http() {
    run(rechecks_apply(Transport::Http));
}

#[test]
fn rechecks_apply_after_candidate_loading_and_refuses_activation_on_revocation_over_a_socket() {
    run(rechecks_apply(Transport::Socket));
}

async fn preserves_inline_credentials(transport: Transport) {
    let f = Fixture::new(transport).await;
    let current = f.generations.current();
    let saved = f.call("config.set", Document::Config.save()).await;
    assert_includes(&saved, json!({ "ok": true, "result": { "written": true } }));
    let saved = f.on_disk(Document::Config);
    assert!(saved.contains(&format!("API_TOKEN: {SECRET}")), "{saved}");
    assert!(saved.contains("# Retain this comment"), "{saved}");
    assert!(Rc::ptr_eq(&f.generations.current(), &current));
    let recorded = json!([{
        "actor": { "principal": "configuration-editor" },
        "operation": "config.set",
        "outcome": "succeeded",
    }]);
    assert_includes(&f.audited(), recorded);
    assert!(!stringify(&f.audited()).contains(SECRET));
    f.close().await;
}

#[test]
fn preserves_untouched_inline_credentials_on_a_patch_and_keeps_save_from_apply_over_http() {
    run(preserves_inline_credentials(Transport::Http));
}

#[test]
fn preserves_untouched_inline_credentials_on_a_patch_and_keeps_save_from_apply_over_a_socket() {
    run(preserves_inline_credentials(Transport::Socket));
}

/// Its result has no editor bytes.
async fn allows_apply_with_only_config_write(transport: Transport) {
    let f = Fixture::with(transport, &[Permission::ConfigWrite]).await;
    let params = json!({
        "expectedRevision": sha256(&text()),
        "expectedGeneration": f.generations.current().snapshot.id,
        "validateOnly": true,
    });
    let applied = f.call("config.apply", params).await;
    assert_includes(&applied, json!({ "ok": true, "result": { "outcome": "validated" } }));
    f.assert_no_secret_sent().await;
    f.close().await;
}

#[test]
fn allows_apply_with_only_config_write_over_http() {
    run(allows_apply_with_only_config_write(Transport::Http));
}

#[test]
fn allows_apply_with_only_config_write_over_a_socket() {
    run(allows_apply_with_only_config_write(Transport::Socket));
}

/// And cleans up a refused replacement.
async fn checks_authority_after_staging_bytes(document: Document) {
    let f = Fixture::new(Transport::Http).await;
    let (changed, _listening) = f.changes();
    let staged = Rc::<Cell<bool>>::default();
    let authorize: Check = {
        let (dir, staged) = (f.dir.path().to_owned(), staged.clone());
        Rc::new(move || {
            let (dir, staged) = (dir.clone(), staged.clone());
            Box::pin(async move {
                if staged_in(&dir).is_empty() {
                    return Ok(());
                }
                staged.set(true);
                Err(auth_forbidden())
            })
        })
    };
    let params = from_value(document.save()).unwrap();
    let refused = f.model.set(params, Some(authorize), None).await.unwrap_err();
    assert_eq!(ProtocolFault::of(&refused).unwrap().code.as_str(), "AUTH_FORBIDDEN");
    assert!(staged.get());
    assert_eq!(f.on_disk(document), document.before());
    assert_eq!(f.staged(), [""; 0]);
    assert_eq!(changed.get(), 0);
    f.close().await;
}

#[test]
fn checks_config_authority_after_staging_bytes() {
    run(checks_authority_after_staging_bytes(Document::Config));
}

#[test]
fn checks_permissions_authority_after_staging_bytes() {
    run(checks_authority_after_staging_bytes(Document::Permissions));
}
