//! Discovery must describe the implementations a daemon has and the grants of its authenticated caller. From
//! packages/daemon/test/operator-integration-discovery.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_admission::launch::{CapturedLaunch, LaunchSelection, Launches, RecordedLaunch};
use orrery_auth::audit::AuditTransport;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::guard::RequestMeta;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, PrincipalKind, ResourceScope, RunScope};
use orrery_auth::{Authorizer, AuthorizerOptions, MethodContext, MethodTable, Permission, Principal, bind_principal};
use orrery_base::{Json, LocalBoxFuture, Result, Work, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions, SubmissionReceipts};
use orrery_control::continuation_admission::{
    ContinuationAdmissionModel, ContinuationAdmissionOptions, ContinuationExecution,
};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::request_submission::ResumeAuthority;
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::AdmissionRetryFaults;
use orrery_model::submission::SubmissionAuthority;
use orrery_protocol::generated::operator_reads::{
    DISCOVERY_ADDED_AFTER_2_36, OPERATOR_DISCOVERY_SCHEMA, OPERATOR_METHODS, OperatorDiscoveryProtocol,
};
use orrery_protocol::generated::revision_input::REVISION_METHODS;
use orrery_protocol::{DaemonCapability, HELLO_PARAMS_SCHEMA, HELLO_RESULT_SCHEMA, PROTOCOL_VERSION};
use orrery_reads::ReadModel;
use orrery_reads::operator_read_model::{Operations, OperatorReadModel, OperatorReadOptions};
use orrery_run::live_input::Execute;
use orrery_run::model::{AgentRegistry, RunState, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_schema::Kind;
use orrery_server::callers::Callers;
use orrery_server::methods::OperatorReads;
use orrery_server::{MethodSources, methods_for};
use orrery_store::{ContinuationLocator, ContinuationLocatorStore, memory_stores};
use orrery_testkit::claims::MemoryRetryClaims;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::NoResources;

const ADMISSIONS: [&str; 3] = ["runs.admit", "admissions.get", "admissions.reconcile"];
const CONTINUATIONS: [&str; 3] = ["runs.continue", "continuations.get", "continuations.reconcile"];
const WORKSPACE: &str = "a05d4634-3cb0-451c-b0ba-6255ac03bf89";

fn optional() -> impl Iterator<Item = &'static str> {
    let named = OPERATOR_METHODS.iter().chain(REVISION_METHODS).copied();
    named.chain(ADMISSIONS).chain(CONTINUATIONS)
}

fn target() -> Json {
    json!({ "workspaceId": WORKSPACE, "instanceId": "030ed95f-f03c-49c0-a3ae-8c932c508311" })
}

/// A credential over everything, with these permissions.
pub fn principal(permissions: &[Permission]) -> Principal {
    Principal {
        id: "operator".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("credential".to_owned()),
        scope: ResourceScope {
            runs: RunScope::All,
            workflows: Grant::All,
            plans: None,
        },
        permissions: permissions.iter().copied().collect(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

/// What the models below stand on. Discovery looks only at which models there are.
pub struct Unused;

const UNUSED: &str = "discovery must not invoke feature services";

#[async_trait(?Send)]
impl SessionFactory for Unused {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        unreachable!("{UNUSED}")
    }
}

#[async_trait(?Send)]
impl Launches for Unused {
    async fn capture_launch(&self, _: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        unreachable!("{UNUSED}")
    }
    async fn restore_launch(&self, _: RecordedLaunch, _: &str) -> Result<Rc<dyn CapturedLaunch>> {
        unreachable!("{UNUSED}")
    }
    async fn restore_direct_launch(&self, _: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>> {
        unreachable!("{UNUSED}")
    }
}

#[async_trait(?Send)]
impl SubmissionReceipts for Unused {
    async fn with_retry_authority(&self, _: Rc<dyn SubmissionAuthority>, _: Work<'_>) -> Result<()> {
        unreachable!("{UNUSED}")
    }
}

#[async_trait(?Send)]
impl ContinuationLocatorStore for Unused {
    async fn bind(&self, _: &ContinuationLocator) -> Result<()> {
        unreachable!("{UNUSED}")
    }
    async fn read(&self, _: &str) -> Result<Option<ContinuationLocator>> {
        unreachable!("{UNUSED}")
    }
    async fn batch(&self) -> Result<Vec<ContinuationLocator>> {
        unreachable!("{UNUSED}")
    }
}

#[async_trait(?Send)]
impl ContinuationExecution for Unused {
    async fn check_resume_authority(&self, _: &str, _: ResumeAuthority) -> Result<()> {
        unreachable!("{UNUSED}")
    }
    async fn with_resume_authority(&self, _: &str, _: ResumeAuthority, _: Execute<'_>) -> Result<RunState> {
        unreachable!("{UNUSED}")
    }
}

/// An engine over memory stores that opens no agent, with nothing in it but what `change` adds.
pub fn engine(change: impl FnOnce(&mut OrchestratorOptions)) -> Rc<Orchestrator> {
    let mut options = OrchestratorOptions::new(
        memory_stores(None),
        Rc::new(AgentRegistry::default()),
        Rc::new(WorkflowRegistry::default()),
        Rc::new(TemplateRegistry::default()),
        Rc::new(Unused),
    );
    change(&mut options);
    Orchestrator::new(options)
}

fn control() -> Rc<ControlModel> {
    let orchestrator = engine(|_| {});
    Rc::new(ControlModel::new(ControlModelOptions {
        reads: Rc::new(ReadModel::new(orchestrator.clone(), None)),
        orchestrator,
        generations: None,
        permissions_file: None,
        config: None,
        clock: None,
    }))
}

fn claims() -> Rc<RegisteredRetryClaims> {
    let store = Rc::new(MemoryRetryClaims::default());
    Rc::new(RegisteredRetryClaims::new(store, Rc::new(AdmissionRetryFaults)))
}

fn admission_retries() -> Rc<AdmissionRetryModel> {
    let (orchestrator, claims) = (engine(|_| {}), claims());
    let stores = orchestrator.stores().clone();
    let direct = DirectAdmissionService::new(stores, claims.clone(), Rc::new(Unused));
    Rc::new(AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: None,
        claims,
        requests: Rc::new(Unused),
        direct: Rc::new(direct.unwrap()),
        checkpoints: None,
        orchestrator,
        execute: Rc::new(|_, _| unreachable!("{UNUSED}")),
        check_resume_authority: None,
        execution_failed: Rc::new(|_| unreachable!("{UNUSED}")),
    }))
}

fn continuation_admissions() -> Rc<ContinuationAdmissionModel> {
    let model = ContinuationAdmissionModel::new(ContinuationAdmissionOptions {
        runtime_activity: None,
        claims: claims(),
        orchestrator: engine(|_| {}),
        locators: Rc::new(Unused),
        schedule: None,
        execution_runtime: Rc::new(Unused),
    });
    model.unwrap()
}

fn authorizer() -> Rc<Authorizer> {
    Authorizer::new(AuthorizerOptions::new(
        Rc::new(NoResources),
        OwnershipStore::in_memory(),
    ))
}

/// A daemon that was started with these capabilities and has no model.
fn daemon(capabilities: Vec<DaemonCapability>) -> MethodSources {
    MethodSources::new("integration-test", capabilities)
}

/// Deliberately stale flags, which must not fabricate implementations.
fn stale() -> Vec<DaemonCapability> {
    let capability = |name: &str| from_value(Json::from(name)).unwrap();
    optional().map(capability).collect()
}

/// Token authentication over a workspace, which says who admits: `admissionAuthorities` and
/// `continuationAccess` in the TypeScript.
fn authenticated(sources: &mut MethodSources) {
    sources.callers = Some(Rc::new(Callers {
        credentials: Rc::new(CredentialStore::in_memory().unwrap()),
        authorizer: authorizer(),
    }));
    sources.submission_workspace_id = Some(WORKSPACE.to_owned());
}

fn admitting(capabilities: Vec<DaemonCapability>) -> MethodSources {
    let mut sources = daemon(capabilities);
    sources.control = Some(control());
    sources.admission_retries = Some(admission_retries());
    authenticated(&mut sources);
    sources
}

fn read_model(grants: &[Permission], operations: Operations) -> OperatorReadModel {
    let principal = principal(grants);
    let options = OperatorReadOptions::new(
        from_value(target()).unwrap(),
        "integration-test",
        OperatorDiscoveryProtocol {
            major: PROTOCOL_VERSION.major,
            minor: PROTOCOL_VERSION.minor,
        },
        Rc::new(move || {
            let principal = principal.clone();
            Box::pin(async move { Ok(principal) }) as LocalBoxFuture<_>
        }),
        Rc::new(|_, _| Box::pin(async { Ok(true) })),
        operations,
    );
    OperatorReadModel::new(options).unwrap()
}

/// Operator reads with these methods, and how often their model was asked for.
fn operator_reads(methods: &[&'static str]) -> (OperatorReads, Rc<Cell<usize>>) {
    let asked = Rc::new(Cell::new(0));
    let (count, names) = (asked.clone(), methods.to_vec());
    let model = move |_: MethodContext| {
        count.set(count.get() + 1);
        let names: Vec<String> = names.iter().map(|&name| name.to_owned()).collect();
        let grants = [Permission::RunsRead, Permission::ArtifactsRead];
        Ok(read_model(&grants, Rc::new(move |_| names.clone())))
    };
    let reads = OperatorReads {
        methods: methods.to_vec(),
        model: Rc::new(model),
    };
    (reads, asked)
}

struct Discovered {
    capabilities: Vec<String>,
    methods: Vec<String>,
}

impl Discovered {
    /// Whether `name` is on offer: as a capability and as a method.
    fn offers(&self, name: &str) -> (bool, bool) {
        let has = |names: &[String]| names.iter().any(|listed| listed == name);
        (has(&self.capabilities), has(&self.methods))
    }
}

/// `hello` of this table.
async fn hello(table: &MethodTable, ctx: MethodContext) -> Discovered {
    let params = json!({ "client": "operator-integration-test", "protocol": PROTOCOL_VERSION });
    let params = HELLO_PARAMS_SCHEMA.parse(&params).unwrap();
    let answer = (table["hello"].handle)(params, ctx).await.unwrap();
    let answer = HELLO_RESULT_SCHEMA.parse(&answer).unwrap();
    Discovered {
        capabilities: from_value(answer["capabilities"].clone()).unwrap(),
        methods: from_value(answer["methods"].clone()).unwrap(),
    }
}

async fn discovery(sources: MethodSources) -> Discovered {
    let table = methods_for(&Rc::new(sources));
    let result = hello(&table, MethodContext::default()).await;
    assert!(result.methods.iter().eq(table.keys()));
    result
}

#[test]
fn hides_every_optional_admission_revision_and_operator_capability_without_its_implementation() {
    local(async {
        let result = discovery(daemon(stale())).await;
        assert_eq!(result.methods, ["hello"]);
        for name in optional() {
            assert_eq!(result.offers(name), (false, false), "{name}");
        }
    });
}

#[test]
fn hides_all_admission_operations_when_one_part_is_missing() {
    local(async {
        let parts: [(&str, fn(&mut MethodSources)); 4] = [
            ("control", |sources| sources.control = None),
            ("admissionRetries", |sources| sources.admission_retries = None),
            // The two halves of the TypeScript's `admissionAuthorities`.
            ("callers", |sources| sources.callers = None),
            ("workspace", |sources| sources.submission_workspace_id = None),
        ];
        for (missing, remove) in parts {
            let mut sources = admitting(stale());
            remove(&mut sources);
            let result = discovery(sources).await;
            for name in ADMISSIONS {
                assert_eq!(result.offers(name), (false, false), "{name} without {missing}");
            }
        }
    });
}

#[test]
fn advertises_installed_admission_operations_without_relying_on_supplied_capability_flags() {
    local(async {
        let result = discovery(admitting(Vec::new())).await;
        for name in ADMISSIONS {
            assert_eq!(result.offers(name), (true, true), "{name}");
        }
    });
}

#[test]
fn advertises_continuation_writes_only_with_control_present() {
    local(async {
        for writable in [false, true] {
            let mut sources = daemon(Vec::new());
            sources.continuation_admissions = Some(continuation_admissions());
            authenticated(&mut sources);
            sources.control = writable.then(control);
            let result = discovery(sources).await;
            assert_eq!(result.offers("continuations.get"), (true, true));
            for name in ["runs.continue", "continuations.reconcile"] {
                assert_eq!(result.offers(name), (writable, writable), "{name}");
            }
        }
    });
}

#[test]
fn advertises_only_the_configured_operator_reads_and_never_invokes_them_during_hello() {
    local(async {
        let configured = ["operator.discover", "operator.page"];
        let (reads, asked) = operator_reads(&configured);
        let mut sources = daemon(stale());
        sources.operator_reads = Some(reads);
        let table = methods_for(&Rc::new(sources));
        let result = hello(&table, MethodContext::default()).await;
        assert!(result.methods.iter().eq(table.keys()));
        for name in OPERATOR_METHODS {
            let on = configured.contains(name);
            assert_eq!(result.offers(name), (on, on), "{name}");
        }
        assert_eq!(asked.get(), 0);
        let discover = &table["operator.discover"].handle;
        let discovered = discover(json!({}), MethodContext::default()).await.unwrap();
        assert_includes(&discovered, json!({ "target": target(), "operations": configured }));
    });
}

#[test]
fn advertises_configured_operator_reads_when_no_capability_flags_were_supplied() {
    local(async {
        let mut sources = daemon(Vec::new());
        sources.operator_reads = Some(operator_reads(OPERATOR_METHODS).0);
        let result = discovery(sources).await;
        // Telemetry is mounted through its explicit source, not the general read inventory. That source is not
        // here yet, and `hello` still takes the inventory's word for the capability: only the method is checked.
        let telemetry = "operator.hostResources";
        for name in OPERATOR_METHODS.iter().filter(|name| **name != telemetry) {
            assert_eq!(result.offers(name), (true, true), "{name}");
        }
        assert!(!result.offers(telemetry).1);
    });
}

// The TypeScript's "advertises revision writes only with control present" has nothing to set here: a daemon has no
// source of `inputs.revise` and the other revision methods yet.

#[test]
fn requires_both_artifact_and_run_grants_for_authenticated_hello() {
    local(async {
        use Permission::{ArtifactsRead, RunsRead};
        let cases: [(&[Permission], bool); 4] = [
            (&[], false),
            (&[RunsRead], false),
            (&[ArtifactsRead], false),
            (&[RunsRead, ArtifactsRead], true),
        ];
        for (grants, visible) in cases {
            let mut sources = daemon(stale());
            sources.operator_reads = Some(operator_reads(OPERATOR_METHODS).0);
            let table = authorizer().guard(&methods_for(&Rc::new(sources)));
            let meta = RequestMeta::of(AuditTransport::Http);
            let ctx = bind_principal(&MethodContext::default(), principal(grants), meta);
            let result = hello(&table, ctx).await;
            assert_eq!(result.offers("operator.artifact"), (visible, visible), "{grants:?}");
        }
    });
}

#[test]
fn keeps_the_legacy_operations_list_for_earlier_clients_and_lists_every_permitted_method_beside_it() {
    local(async {
        use Permission::{ArtifactsRead, ConfigRead, ConfigWrite, RunsRead};
        let discover = async |grants: &[Permission]| {
            let authorizer = authorizer();
            let permitted = move |principal: &Principal| {
                let names = ["operator.discover", "operator.page", "config.get", "templates.delete"];
                let permitted = authorizer.permitted_methods(principal, names);
                permitted.into_iter().map(str::to_owned).collect()
            };
            read_model(grants, Rc::new(permitted)).discover().await.unwrap()
        };
        let has = |names: &[String], name: &str| names.iter().any(|listed| listed == name);

        let writer = discover(&[RunsRead, ArtifactsRead, ConfigRead, ConfigWrite]).await;
        let mut all = writer.all_operations.clone().unwrap();
        assert!(has(&all, "templates.delete"));
        assert!(!has(&writer.operations, "templates.delete"));
        all.retain(|name| !DISCOVERY_ADDED_AFTER_2_36.contains(&name.as_str()));
        assert_eq!(writer.operations, all);

        // The new field follows the caller's grants exactly like the old one: no write, no delete.
        let reader = discover(&[RunsRead, ArtifactsRead, ConfigRead]).await;
        let all = reader.all_operations.unwrap();
        assert!(!has(&all, "templates.delete"));
        assert!(has(&all, "config.get"));

        // An earlier client's schema strips the new field and parses the rest.
        let Kind::Pipe(_, newest) = &OPERATOR_DISCOVERY_SCHEMA.node().kind else {
            panic!("the schema reads the version under its old name first")
        };
        let earlier = newest.omit(&["allOperations"]);
        let read = earlier.parse(&to_value(&writer)).unwrap();
        assert_eq!(read["operations"], json!(writer.operations));
        assert_eq!(read.get("allOperations"), None);
    });
}
