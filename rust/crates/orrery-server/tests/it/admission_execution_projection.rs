//! Authorized HTTP/WS first-start evidence is read-only and distinct from live attachment. From
//! packages/daemon/test/admission-execution-projection.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_admission::admission_execution::{
    AdmissionExecutionStatus, publish_admission_execution_policy, read_admission_execution_status,
};
use orrery_admission::generated::admission_execution::AdmissionExecutionBinding;
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_auth::credentials::{CredentialStore, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, Permission};
use orrery_base::{Json, LocalBoxFuture, OrreryError, json};
use orrery_js::json::stringify;
use orrery_model::MutationActor;
use orrery_protocol::{
    AdmissionExecutionView, AdmissionExecutionViewReason, AdmissionExecutionViewState, DaemonCapability,
    PROTOCOL_VERSION,
};
use orrery_reads::ReadModel;
use orrery_run::orchestrator::StartRunOptions;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::Stores;
use orrery_sys::crypto::random_uuid;

use super::support::{Client, request, rpc_as, run};
use super::watched_stores::{Watched, watch};
use super::workspace_app::{App, Setup, app, issue_for};

const TINY: &str = "\
id: tiny
name: Tiny
version: '1'
start: s
nodes: {s: {type: start}, e: {type: end}}
edges: [{from: s, to: e}]
";

type AfterRead = Rc<dyn Fn() -> LocalBoxFuture<'static, ()>>;

struct Fixture {
    app: App,
    run_id: String,
    alice: Issued,
    bob: Issued,
    no_read: Issued,
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    watched: Watched,
    /// How often the evidence was read.
    source_reads: Rc<Cell<usize>>,
    after_read: Rc<RefCell<Option<AfterRead>>>,
    daemon: DaemonHandle,
}

/// What `serve` shows of the evidence.
async fn view_of(stores: &Stores, run_id: &str, after_read: Option<AfterRead>) -> Option<AdmissionExecutionView> {
    let status = read_admission_execution_status(stores, run_id).await;
    if let Some(after_read) = after_read {
        after_read().await;
    }
    let uncertain = |reason| AdmissionExecutionView {
        state: AdmissionExecutionViewState::Uncertain,
        reason: Some(reason),
    };
    match status {
        AdmissionExecutionStatus::Ordinary => None,
        AdmissionExecutionStatus::Ready(_) => Some(AdmissionExecutionView::new(AdmissionExecutionViewState::Pending)),
        AdmissionExecutionStatus::Started(_) => Some(AdmissionExecutionView::new(AdmissionExecutionViewState::Started)),
        AdmissionExecutionStatus::Unknown => Some(uncertain(AdmissionExecutionViewReason::LegacyEvidence)),
        AdmissionExecutionStatus::Blocked => Some(uncertain(AdmissionExecutionViewReason::EvidenceUnavailable)),
    }
}

async fn fixture() -> Fixture {
    let watched = Watched::default();
    let hooks = watched.clone();
    let setup = Setup {
        stores: Some(Box::new(move |stores| watch(stores, &hooks))),
        ..Setup::default()
    };
    let app = app(&[TINY], setup).await;
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let alice = issue_for(&credentials, "alice", &[Permission::RunsRead], "tiny").await;
    let bob = issue_for(&credentials, "bob", &[Permission::RunsRead], "tiny").await;
    let no_read = issue_for(&credentials, "alice", &[Permission::RunsStart], "tiny").await;
    let ownership = OwnershipStore::in_memory();
    let launch = app
        .generations
        .capture_launch(LaunchSelection::workflow("tiny"))
        .await
        .unwrap();
    let actor = MutationActor {
        principal_id: "alice".to_owned(),
        credential_id: Some(alice.credential.id.clone()),
        via: None,
    };
    let admission_id = format!("direct_{}", random_uuid());
    let start = StartRunOptions {
        actor: Some(actor.clone()),
        admission_run_id: Some(format!("run_{}", random_uuid())),
        direct_admission_id: Some(admission_id.clone()),
        ..StartRunOptions::default()
    };
    let run_id = launch.start_run(start).await.unwrap();
    ownership.record(&run_id, "alice").unwrap();
    ownership.flush(&run_id).await.unwrap();
    let binding = json!({
        "kind": "direct",
        "admissionId": admission_id,
        "runId": run_id,
        "workspaceId": "workspace",
        "actor": { "principalId": "alice", "credentialId": alice.credential.id },
        "generationId": launch.generation_id(),
        "workflow": orrery_js::json::to_value(launch.workflow()),
    });
    let binding: AdmissionExecutionBinding = orrery_js::json::from_value(binding).unwrap();
    let stores = app.stores().clone();
    publish_admission_execution_policy(&stores, &binding).await.unwrap();

    let source_reads = Rc::new(Cell::new(0));
    let after_read: Rc<RefCell<Option<AfterRead>>> = Rc::default();
    let mut sources = MethodSources::new(
        "test",
        vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe],
    );
    sources.reads = Some(Rc::new(ReadModel::new(app.orchestrator.clone(), None)));
    let engine = EngineSource::new(app.orchestrator.clone());
    sources.source = Some(engine.clone());
    let (counted, after) = (source_reads.clone(), after_read.clone());
    sources.admission_execution_source = Some(Rc::new(move |run_id| {
        counted.set(counted.get() + 1);
        let (stores, after) = (stores.clone(), after.borrow().clone());
        Box::pin(async move { Ok(view_of(&stores, &run_id, after).await) })
    }));
    let auth = TokenAuthOptions::new(credentials.clone(), ownership.clone(), engine);
    let daemon = start_daemon(DaemonOptions::new(sources, DaemonAuthOptions::Token(auth)))
        .await
        .unwrap();
    Fixture {
        app,
        run_id,
        alice,
        bob,
        no_read,
        credentials,
        ownership,
        watched,
        source_reads,
        after_read,
        daemon,
    }
}

#[derive(Clone, Copy, Debug)]
enum Transport {
    Http,
    Ws,
}

/// Alice's `runs.get`, on a connection that is open already.
enum Reader<'a> {
    Http(&'a Fixture),
    Ws(&'a Fixture, Box<Client>),
}

impl Reader<'_> {
    async fn read(&mut self) -> Json {
        match self {
            Reader::Http(fixture) => fixture.http(&fixture.alice.token).await,
            Reader::Ws(fixture, client) => client.call("runs.get", json!({ "runId": fixture.run_id })).await,
        }
    }
}

impl Fixture {
    async fn http(&self, token: &str) -> Json {
        let get = request(1, "runs.get", json!({ "runId": self.run_id }));
        rpc_as(&self.daemon, token, &get).await
    }

    async fn reader(&self, transport: Transport) -> Reader<'_> {
        match transport {
            Transport::Http => Reader::Http(self),
            Transport::Ws => {
                let mut client = Client::open_as(&self.daemon, &self.alice.token).await;
                let hello = json!({ "client": "admission-projection-test", "protocol": PROTOCOL_VERSION });
                let hello = client.call("hello", hello).await;
                assert_eq!(hello["ok"], json!(true));
                Reader::Ws(self, Box::new(client))
            }
        }
    }

    fn after_read<W: Future<Output = ()> + 'static>(&self, action: impl Fn() -> W + 'static) {
        self.after_read.replace(Some(Rc::new(move || Box::pin(action()))));
    }
}

fn view(response: &Json) -> &Json {
    assert_eq!(response["ok"], json!(true), "{response:?}");
    &response["result"]["admissionExecution"]
}

fn assert_refused_without_evidence(response: &Json) {
    assert_eq!(response["ok"], json!(false));
    assert!(!stringify(response).contains("admissionExecution"), "{response:?}");
}

/// Runs a case over each of the transports.
fn over_both<W: Future<Output = ()>>(case: impl Fn(Transport) -> W) {
    for transport in [Transport::Http, Transport::Ws] {
        run(case(transport));
    }
}

#[test]
fn reports_real_protected_pending_evidence_over_http_and_ws_without_attaching_or_rewriting() {
    run(async {
        let f = fixture().await;
        let stores = f.app.stores();
        let before = stores.events.read(&f.run_id).await.unwrap();
        for transport in [Transport::Http, Transport::Ws] {
            let response = f.reader(transport).await.read().await;
            assert_eq!(*view(&response), json!({ "state": "pending" }), "{transport:?}");
        }
        assert_eq!(stores.events.read(&f.run_id).await.unwrap(), before);
        let lease = stores.leases.get(&format!("run:{}", f.run_id)).await.unwrap();
        assert!(lease.is_none());
        f.daemon.close().await.unwrap();
    });
}

#[test]
fn refuses_denied_resources_and_grants_before_reading_protected_execution_evidence() {
    run(async {
        let f = fixture().await;
        assert_eq!(f.http(&f.bob.token).await["ok"], json!(false));
        assert_eq!(f.http(&f.no_read.token).await["ok"], json!(false));
        assert_eq!(f.source_reads.get(), 0);
        f.daemon.close().await.unwrap();
    });
}

#[test]
fn rechecks_current_resource_ownership_after_the_protected_asynchronous_read() {
    over_both(async |transport| {
        let f = fixture().await;
        let (ownership, run_id) = (f.ownership.clone(), f.run_id.clone());
        f.after_read(move || {
            let (ownership, run_id) = (ownership.clone(), run_id.clone());
            async move {
                ownership.forget(&run_id, "alice").unwrap();
                ownership.flush(&run_id).await.unwrap();
            }
        });
        let response = f.reader(transport).await.read().await;
        assert_refused_without_evidence(&response);
        assert_eq!(f.source_reads.get(), 1);
        f.daemon.close().await.unwrap();
    });
}

#[test]
fn does_not_turn_a_failed_journal_read_into_empty_or_pending_success() {
    over_both(async |transport| {
        let f = fixture().await;
        let mut reader = f.reader(transport).await;
        f.watched
            .generation
            .once(|| async { Err(OrreryError::plain("unavailable")) });
        let expected = json!({ "state": "uncertain", "reason": "evidence-unavailable" });
        assert_eq!(*view(&reader.read().await), expected);
        f.daemon.close().await.unwrap();
    });
}

#[test]
fn does_not_return_evidence_after_the_original_credential_is_revoked() {
    over_both(async |transport| {
        let f = fixture().await;
        let mut reader = f.reader(transport).await;
        let (credentials, id) = (f.credentials.clone(), f.alice.credential.id.clone());
        f.after_read(move || {
            let (credentials, id) = (credentials.clone(), id.clone());
            async move {
                credentials.revoke(&id).await.unwrap();
            }
        });
        assert_refused_without_evidence(&reader.read().await);
        f.daemon.close().await.unwrap();
    });
}
