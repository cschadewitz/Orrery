//! The method table: one entry per protocol method, each with the schema its params are parsed with.
//! The transport is deliberately unaware of what any method does; adding a method is one entry here
//! plus its schemas in `packages/protocol`.
//!
//! What a daemon cannot answer is not in its table: `--read-only` has no `control`, so a control
//! call is an unknown method, not a method that refuses. "Absent" and "present but refusing" are
//! different promises, and a client that has to hide a button needs the first one.

mod admissions;
mod agents;
mod config;
mod control;
mod coordinator;
mod devices;
mod evals;
mod files;
mod hooks;
mod inputs;
mod judge;
mod mobile;
mod operator;
mod operator_reads;
mod peer_bridge;
mod plan;
mod reads;
mod remotes;
mod row;
mod secrets;
mod triggers;
mod ui;
mod usage;

use std::rc::Rc;

use orrery_auth::method::Handler;
use orrery_auth::{Method, MethodTable, SubscriptionSource};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result};
use orrery_config::{ConfigModel, WorkflowInputsModel};
use orrery_control::admission_retry::AdmissionRetryModel;
use orrery_control::continuation_admission::ContinuationAdmissionModel;
use orrery_control::control::ControlModel;
use orrery_control::live_input_notifications::LiveInputChangeSource;
use orrery_control::maintenance::Maintenance;
use orrery_control::operator_commands::OperatorCommandModel;
use orrery_control::operator_mutations::OperatorMutationComposition;
use orrery_control::plan_control::PlanControlModel;
use orrery_control::request_submission::RequestSubmissionModel;
use orrery_coordinator::coordinator_model::CoordinatorModel;
use orrery_coordinator::relay::CoordinatorRelays;
use orrery_coordinator::relay_credential::RelayCredentialSource;
use orrery_core::features::feature_enabled;
use orrery_delegation::peer_bridge_remote::PeerBridgeModel;
use orrery_delegation::remotes_model::RemotesModel;
use orrery_js::json;
use orrery_protocol::FILE_FIELDS;
use orrery_protocol::generated::operator_reads::OPERATOR_METHODS;
use orrery_protocol::generated::workflow_inputs::WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA;
use orrery_protocol::handshake::{
    DaemonCapability, Deployment, HELLO_METHOD, HELLO_PARAMS_SCHEMA, HelloParams, HelloResultIdentity, StoreStatus,
    announced_capabilities, deployment_for_reader,
};
use orrery_protocol::hooks::HOOK_FIELDS;
use orrery_protocol::host_resources::host_reading_methods_of;
use orrery_protocol::legacy_wire::{LEGACY_VERSION_FIELD, VERSION_FIELD};
use orrery_protocol::subscriptions::{
    SUBSCRIBE_METHOD, SUBSCRIBE_PARAMS_SCHEMA, UNSUBSCRIBE_METHOD, UNSUBSCRIBE_PARAMS_SCHEMA,
};
use orrery_protocol::version::{
    PROTOCOL_WINDOW, ProtocolVersion, ProtocolWindow, describe_protocol_refusal, is_compatible, negotiate_protocol,
};
use orrery_reads::agent_model::AgentModel;
use orrery_reads::plan_model::PlanModel;
use orrery_reads::read_model::ReadModel;
use orrery_reads::usage_model::UsageModel;
use orrery_schema::Schema;
use orrery_store::PlanJournal;
use orrery_triggers::intake_model::IntakeModel;
use orrery_triggers::triggers_control::TriggersControl;
use orrery_triggers::triggers_model::TriggersModel;
use orrery_ui::data::UiDataMethodsOptions;
use orrery_ui::memory_methods::memory_methods;
use orrery_ui::memory_model::MemoryModel;
use orrery_ui::peers_methods::{PeerSteer, PeersMethodSources, peers_methods};
use orrery_ui::peers_model::PeersModel;
use orrery_ui::peers_principal::PrincipalPeersModel;
use orrery_ui::view_service::UiViewService;

use crate::callers::{AdmissionExecutionSource, Callers, WorkspaceCallers};
use crate::revisions::{CallerRevisions, RevisionSources};

pub use devices::Devices;
pub use evals::EvalsMethods;
pub use hooks::{ActingOnHooks, HookMethods};
pub use judge::{JudgeKeyCheck, JudgeStatusRead, JudgeStatusSource};
pub use mobile::Mobile;
pub use operator_reads::OperatorReads;
pub use peer_bridge::{LoggedRuns, peer_bridge};
use row::row;
pub use secrets::{CurrentPrincipal, SecretsRead};
pub use triggers::{CallerMay, TriggerSources};

/// What this daemon can answer from: the long-lived half of the TypeScript's `MethodContext`, whose
/// other half belongs to one call and is [`orrery_auth::MethodContext`]. An absent model leaves its
/// methods out of the table and out of `hello.methods`.
///
/// Each piece's model is a field here: `Option<Rc<Model>>`, under its TypeScript name. A crate that
/// makes whole tables (`templateMethods`, `dashboardMethods`, …) exports the function that makes one,
/// and `methods_for` puts it in its place.
pub struct MethodSources {
    /// The protocols this daemon answers `hello` in (#880). A test sets it to stand a daemon one major
    /// ahead of its clients.
    pub protocol_window: ProtocolWindow,
    pub identity: Option<HelloResultIdentity>,
    /// Orrery's own version, reported in `hello`.
    pub orrery_version: String,
    pub process_id: Option<u32>,
    pub store_dir: Option<String>,
    /// How this daemon was installed, reported in `hello`: the managed server updater that launched it
    /// (#879), or the container image it runs from (#1866, withheld below protocol 2.160).
    pub deployment: Option<Deployment>,
    /// The store's backend and the desktop app's SQLite switch (#339), reported in `hello`.
    pub store: Option<StoreStatus>,
    pub capabilities: Vec<DaemonCapability>,
    /// The run, input, claim, artifact and workflow projections. Absent when the daemon serves no store.
    pub reads: Option<Rc<ReadModel>>,
    /// The plan projections, `ReadModel.plans` in the TypeScript. Present when the daemon serves a plan.
    pub plans: Option<Rc<PlanModel>>,
    /// The plan's writes (`plan.write`). Absent on a read-only daemon, as `control` is.
    pub plan_control: Option<Rc<PlanControlModel>>,
    /// The plan journal, whose entries become `plan.changed`: `planSource` in the TypeScript.
    pub plan_changes: Option<Rc<dyn PlanJournal>>,
    /// `secrets.list` and `secrets.check` (#336). The server makes it from `DaemonOptions::secrets`.
    pub secrets: Option<SecretsRead>,
    /// `judge.status` (#701), answered for the caller's current principal. The server makes it from
    /// `DaemonOptions::judge_status`.
    pub judge_status: Option<JudgeStatusRead>,
    /// `remotes.*` (#1206): enrollment of delegation remotes by this daemon. Set only on a daemon that may
    /// write its workspace.
    pub remotes: Option<RemotesModel>,
    /// Hooks (#1938, protocol 2.130), present only while the `hooks` flag is on: the reads under
    /// `config.read`, so a `--read-only` daemon answers them too, and the owner's acts (#1944) where this
    /// daemon has `control`. The server makes it from `DaemonOptions::hooks`.
    pub hooks: Option<HookMethods>,
    /// The writing half. Present means this daemon drives runs - it advertises `runs.control`, answers
    /// the control methods, and holds a lease on every run it touches. Absent is `orrery serve
    /// --read-only`: the methods are not in the table and not in `hello.methods`.
    pub control: Option<Rc<ControlModel>>,
    /// Submitted Requests (`requests.*`). Like the three models below it answers only with token
    /// authentication and a `submission_workspace_id`: a receipt belongs to one principal of one
    /// workspace.
    pub request_submissions: Option<Rc<RequestSubmissionModel>>,
    /// Admission under a key (`runs.admit`, `runs.recover`, `admissions.*`, and `runs.start`).
    pub admission_retries: Option<Rc<AdmissionRetryModel>>,
    pub continuation_admissions: Option<Rc<ContinuationAdmissionModel>>,
    /// Keyed answers and cancels (#474), which `operator.answer` and `operator.cancel` go through.
    pub operator_commands: Option<Rc<OperatorCommandModel>>,
    /// The corrections a person gives at a gate instead of an answer (`inputs.revise` and the methods
    /// beside it). Offered only with token authentication, this daemon's identity and control.
    pub revision_sources: Option<RevisionSources>,
    /// The workspace that admits, which every receipt names.
    pub submission_workspace_id: Option<String>,
    /// How an admitted run is driven, shown in `runs.get`. Token authentication only.
    pub admission_execution_source: Option<AdmissionExecutionSource>,
    /// `operator.hostResources` (#490): the daemon's own machine. The server makes it from
    /// `DaemonOptions::host_resources`; never a collector constructed by the method table.
    pub host_resource_read: Option<Handler>,
    /// Device pairing (#472). The server makes it from `DaemonOptions::devices`.
    pub devices: Option<Devices>,
    /// What a paired phone reads and does (#472). The server makes it from `DaemonOptions::devices`.
    pub mobile: Option<Mobile>,
    /// The operator reads. The server makes it from `DaemonOptions::operator`. Their commands
    /// (`operator.admitRun` and the rest) are offered beside them.
    pub operator_reads: Option<OperatorReads>,
    /// How an operator command calls this table. The server fills it in.
    pub operator_mutations: Option<Rc<dyn OperatorMutationComposition>>,
    /// Who calls, with token authentication. The server fills it in.
    pub callers: Option<Rc<Callers>>,
    /// Side-effect-free launch preflight, using the same resolver as admission.
    pub workflow_inputs: Option<Rc<WorkflowInputsModel>>,
    /// Handshake health and the ping that produces it. Present whenever the daemon has a configured
    /// agent registry, `--read-only` or not: neither method touches a run.
    pub agents: Option<Rc<AgentModel>>,
    /// The workspace's two configuration documents (#174, #266). Present whenever the daemon was
    /// started over a config directory, `--read-only` or not: `config.get` is a read, and a read-only
    /// daemon answers it. The writes also need `control`.
    pub config: Option<Rc<ConfigModel>>,
    /// Project memory (#1397), present only while the `project-memory` flag is on: its reads always, its
    /// writes only where this daemon has `control`.
    pub memory: Option<MemoryModel>,
    /// The coordinator (#1880), present only while the `coordinator` flag is on: its reads always, its
    /// writes only where this daemon has `control`.
    pub coordinator: Option<Rc<dyn CoordinatorModel>>,
    /// The app relays (#1903, 2.90), present only beside the coordinator service and its linked daemons:
    /// the socket answers `coordinator.relay.offer` and `coordinator.relay.result` with it.
    pub coordinator_relays: Option<CoordinatorRelays>,
    /// The credentials an app relay may be issued (#1903), present only with token authentication and the
    /// `coordinator` flag; `coordinator.relay.credential` is mounted only where the daemon writes.
    pub coordinator_relay_credentials: Option<RelayCredentialSource>,
    /// Peer collaboration's operator reads (#377), present only while the experimental `peer-collaboration`
    /// flag is on and the daemon has a peer service. The cancel also needs `control`.
    pub peers: Option<PeersModel>,
    /// `peers.steer` (#1854), an operator's guidance into a step's running turn. Beside `peers` only.
    pub peer_steer: Option<PeerSteer>,
    /// A coordinator thread as a principal participant (#1890). Beside `peers` only, with both flags on.
    pub principal_peers: Option<PrincipalPeersModel>,
    /// A person's own agent-designed views (#1967), present only while the `agent-ui` flag is on and the
    /// daemon stores views. The server makes it from `DaemonOptions::ui_views`.
    pub ui: Option<UiViewService>,
    /// A view's data (#1968), present beside `ui`: where `ui.data.query` reads a stored revision, the
    /// per-principal rate limit, and the guarded table each binding is read through as the caller.
    pub ui_data: Option<Rc<UiDataMethodsOptions>>,
    /// Feedback triggers' reads (#1852), present only with `feedback-triggers` on and the stores wired:
    /// [`TriggerSources::mount`] fills this in, and the two below.
    pub triggers: Option<Rc<TriggersModel>>,
    /// The intake journal's reads (#1852), present only with `feedback-triggers` on and the journal wired.
    pub intake: Option<Rc<IntakeModel>>,
    /// `triggers.setEnabled` (#1852, 2.81) and `triggers.settleEffect` (#454, 2.180): flag on, a control source given, and never `--read-only`.
    pub triggers_control: Option<Rc<TriggersControl>>,
    /// Whether the caller holds `triggers.manage` on its credential as it stands at this call; without it nobody does.
    pub may_manage_triggers: Option<CallerMay>,
    /// Evals (#2474), present only with the `evals` flag on and a source wired. The server makes it from
    /// `DaemonOptions::evals`.
    pub evals: Option<EvalsMethods>,
    /// The usage ledger (#345), present only while the `usage-ledger` flag is on. The server makes it from
    /// `DaemonOptions::usage`.
    pub usage: Option<Rc<UsageModel>>,
    /// The delegation bridge's remote end (#376), present only while the experimental `peer-collaboration`
    /// flag is on, over the daemon's peer service. Its methods control a run, so they also need `control`.
    pub peer_bridge: Option<Rc<PeerBridgeModel>>,
    /// The dashboard's methods (#2004, #2017, #2007), present only with the `daemon-dashboard` flag on and
    /// token authentication. The server fills it in.
    pub dashboard: Option<MethodTable>,
    /// Tells when a waiting question lapses: the live execution runtime's port.
    pub live_inputs: Option<Rc<dyn LiveInputChangeSource>>,
    /// What decides whether a call is let in while the daemon is updated. The server fills it in.
    pub maintenance: Option<Maintenance>,
    /// The engine feed subscriptions read from. Present means the daemon serves a WebSocket endpoint and
    /// advertises `subscribe`/`unsubscribe`; absent means it does not.
    pub source: Option<Rc<dyn SubscriptionSource>>,
}

impl MethodSources {
    pub fn new(orrery_version: impl Into<String>, capabilities: Vec<DaemonCapability>) -> Self {
        MethodSources {
            protocol_window: PROTOCOL_WINDOW,
            identity: None,
            orrery_version: orrery_version.into(),
            process_id: None,
            store_dir: None,
            deployment: None,
            store: None,
            capabilities,
            reads: None,
            plans: None,
            plan_control: None,
            plan_changes: None,
            secrets: None,
            judge_status: None,
            remotes: None,
            hooks: None,
            control: None,
            request_submissions: None,
            admission_retries: None,
            continuation_admissions: None,
            operator_commands: None,
            revision_sources: None,
            submission_workspace_id: None,
            admission_execution_source: None,
            host_resource_read: None,
            devices: None,
            mobile: None,
            operator_reads: None,
            operator_mutations: None,
            callers: None,
            workflow_inputs: None,
            agents: None,
            config: None,
            memory: None,
            coordinator: None,
            coordinator_relays: None,
            coordinator_relay_credentials: None,
            peers: None,
            peer_steer: None,
            principal_peers: None,
            ui: None,
            ui_data: None,
            triggers: None,
            intake: None,
            triggers_control: None,
            may_manage_triggers: None,
            evals: None,
            usage: None,
            peer_bridge: None,
            dashboard: None,
            live_inputs: None,
            maintenance: None,
            source: None,
        }
    }

    /// The callers of the models that admit work. `None` without token authentication or a workspace.
    pub(crate) fn submitting(&self) -> Option<WorkspaceCallers> {
        Some(WorkspaceCallers {
            callers: self.callers.clone()?,
            workspace_id: self.submission_workspace_id.clone().filter(|id| !id.is_empty())?,
        })
    }

    fn admissions(&self) -> Option<(&Rc<AdmissionRetryModel>, WorkspaceCallers)> {
        self.admission_retries.as_ref().zip(self.submitting())
    }

    pub(crate) fn continuations(&self) -> Option<(&Rc<ContinuationAdmissionModel>, WorkspaceCallers)> {
        self.continuation_admissions.as_ref().zip(self.submitting())
    }

    /// `ctx.revisionInputs` and what goes with it.
    fn revisions(&self) -> Option<CallerRevisions> {
        self.control.as_ref()?;
        Some(CallerRevisions {
            callers: self.callers.clone()?,
            workspace_id: self.identity.as_ref()?.workspace_id.clone(),
            sources: self.revision_sources.clone()?,
        })
    }

    /// Whether this daemon takes `runs.admit` `collaboration` (#376, protocol 2.102): only when it serves
    /// the delegation bridge for what it records, which is with `peer-collaboration` on, a peer service,
    /// this daemon's identity and control (`peers.bridge.*` are listed on the same terms).
    fn bridges_collaboration(&self) -> bool {
        self.peer_bridge.is_some() && self.control.is_some()
    }
}

/// What a daemon with these sources answers. `hello.methods` is this table's keys, so a method this
/// daemon will not answer is a method it does not advertise. The rows stand in the TypeScript's order.
pub fn methods_for(sources: &Rc<MethodSources>) -> MethodTable {
    let mut table = MethodTable::new();
    table.insert(HELLO_METHOD.to_owned(), hello(sources.clone()));
    if let Some(model) = &sources.reads {
        reads::add(&mut table, model, sources);
    }
    if let Some(secrets) = &sources.secrets {
        secrets::add(&mut table, secrets);
    }
    if let Some(status) = &sources.judge_status {
        judge::add(&mut table, status);
    }
    if let Some(model) = &sources.remotes {
        remotes::add(&mut table, model);
    }
    // A run's files as bytes (#2534, 2.193): with the incubating flag only.
    if let Some(model) = sources.reads.as_ref().filter(|_| feature_enabled("remote-files")) {
        files::add(&mut table, &model.files, &model.file_list);
    }
    ui::add(&mut table, sources);
    if let Some(hooks) = &sources.hooks {
        hooks::add(&mut table, hooks, sources.control.is_some());
    }
    if let Some(model) = &sources.usage {
        usage::add(&mut table, model);
    }
    if let Some(model) = &sources.memory {
        table.extend(memory_methods(model, sources.control.is_some()));
    }
    if let Some(devices) = &sources.devices {
        devices::add(&mut table, devices);
    }
    if let Some(mobile) = &sources.mobile {
        mobile::add(&mut table, mobile);
    }
    if let Some(model) = &sources.peers {
        table.extend(peers_methods(PeersMethodSources {
            peers: model.clone(),
            control: sources.control.is_some(),
            steer: sources.peer_steer.clone(),
            principals: sources.principal_peers.clone(),
        }));
    }
    if let Some(model) = &sources.peer_bridge
        && sources.control.is_some()
    {
        peer_bridge::add(&mut table, model);
    }
    if let Some(dashboard) = &sources.dashboard {
        table.extend(dashboard.clone());
    }
    if sources.coordinator.is_some() && sources.coordinator_relays.is_some() {
        coordinator::add_relay(&mut table);
    }
    if let Some(source) = &sources.coordinator_relay_credentials
        && sources.control.is_some()
    {
        coordinator::add_relay_credential(&mut table, source);
    }
    if let Some(model) = &sources.coordinator {
        coordinator::add(&mut table, model, sources.control.is_some());
    }
    triggers::add(&mut table, sources);
    if let Some(read) = &sources.host_resource_read {
        let method = Method {
            params: operator_reads::ANY_PARAMS.clone(),
            handle: read.clone(),
        };
        table.insert("operator.hostResources".to_owned(), method);
    }
    if let Some(reads) = &sources.operator_reads {
        operator_reads::add(&mut table, reads);
    }
    if let Some(model) = &sources.plans {
        plan::add(&mut table, model);
    }
    if sources.source.is_some() {
        table.insert(
            SUBSCRIBE_METHOD.to_owned(),
            socket_only(SUBSCRIBE_METHOD, &SUBSCRIBE_PARAMS_SCHEMA),
        );
        table.insert(
            UNSUBSCRIBE_METHOD.to_owned(),
            socket_only(UNSUBSCRIBE_METHOD, &UNSUBSCRIBE_PARAMS_SCHEMA),
        );
    }
    if let Some(model) = &sources.control {
        control::add(&mut table, model, sources);
    }
    if let (Some(model), Some(callers), true) = (
        &sources.request_submissions,
        sources.submitting(),
        sources.control.is_some(),
    ) {
        admissions::add_requests(&mut table, model, &callers);
    }
    if let (Some((model, callers)), true) = (sources.admissions(), sources.control.is_some()) {
        admissions::add_admissions(&mut table, model, &callers, sources);
    }
    if let Some((model, callers)) = sources.continuations() {
        admissions::add_continuations(&mut table, model, &callers, sources.control.is_some());
    }
    if let Some(revisions) = &sources.revisions() {
        inputs::add_revisions(&mut table, revisions);
    }
    if let Some(model) = &sources.workflow_inputs {
        // Read-only, but requires launch authority before resolving a workflow.
        let schema = &WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA;
        row!(table, with schema, model, "workflows.validateInputs", |inputs, params, _| {
            inputs.validate_inputs(params).await
        });
    }
    if let Some(model) = &sources.plan_control {
        plan::add_control(&mut table, model);
    }
    if let Some(model) = &sources.agents {
        agents::add(&mut table, model);
    }
    if let Some(model) = &sources.config {
        config::add(&mut table, model, sources);
    }
    table.extend(operator::mutations(sources));
    table.extend(operator::sessions(sources));
    match &sources.maintenance {
        Some(maintenance) => maintenance.wrap(&table),
        None => table,
    }
}

/// `subscribe` and `unsubscribe` need a connection to push on, and `/rpc` has not got one. They are in
/// the table so that `hello.methods` can offer them and a client that calls them over HTTP is told why
/// it cannot, rather than being told the method does not exist.
pub(crate) fn socket_only(method: &'static str, params: &Schema) -> Method {
    Method::json(params, move |_, _| async move {
        let message = format!("'{method}' needs a connection to push on: call it over the WebSocket endpoint");
        let mut details = JsonObject::new();
        details.insert("method".to_owned(), Json::from(method));
        Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details))
    })
}

// ---------------------------------------------------------------- hello

/// `hello`: check the client's protocol version and describe this daemon.
fn hello(sources: Rc<MethodSources>) -> Method {
    Method::new(&HELLO_PARAMS_SCHEMA, move |params: HelloParams, _ctx| {
        let answer = answer_hello(&sources, params);
        async move { answer }
    })
}

fn answer_hello(sources: &Rc<MethodSources>, params: HelloParams) -> Result<Json> {
    // #880: the client's own version first, then the previous major it can fall back to. The daemon
    // answers in the highest protocol both sides share, inside its window.
    let window = &sources.protocol_window;
    let offered: Vec<ProtocolVersion> = [Some(params.protocol.clone()), params.fallback.clone()]
        .into_iter()
        .flatten()
        .collect();
    let Some((protocol, _)) = negotiate_protocol(&offered, window) else {
        let mut details = JsonObject::new();
        put(&mut details, "client", Some(&params.protocol));
        put(&mut details, "fallback", params.fallback.as_ref());
        put(&mut details, "daemon", Some(&window.current));
        put(&mut details, "previous", window.previous.as_ref());
        return Err(
            OrreryError::new(ErrorCode::NotSupported, describe_protocol_refusal(&offered, window))
                .with_details(details),
        );
    };
    // A container deployment (2.160) would fail an older client's whole parse (#1866). The daemon
    // answers in its own version, so the reader is the client's: the version it says it reads (2.183,
    // #2380). A client that does not say is taken at the version it offered that the answer is
    // compatible with.
    let reader = params
        .reads
        .as_ref()
        .or_else(|| offered.iter().find(|client| is_compatible(client, protocol)))
        .unwrap_or(&params.protocol);
    let deployment = sources
        .deployment
        .as_ref()
        .and_then(|deployment| deployment_for_reader(deployment, reader));

    let mut hello = JsonObject::new();
    put(&mut hello, "protocol", Some(protocol));
    put(&mut hello, LEGACY_VERSION_FIELD, Some(&sources.orrery_version));
    put(&mut hello, VERSION_FIELD, Some(&sources.orrery_version));
    put(&mut hello, "processId", sources.process_id.as_ref());
    put(&mut hello, "identity", sources.identity.as_ref());
    put(
        &mut hello,
        "storeDir",
        sources.store_dir.as_ref().filter(|dir| !dir.is_empty()),
    );
    put(&mut hello, "deployment", deployment.as_ref());
    put(&mut hello, "store", sources.store.as_ref());
    let session_slots = sources.agents.as_ref().map(|agents| agents.session_slots_summary());
    put(&mut hello, "sessionSlots", session_slots.as_ref());
    put(&mut hello, "capabilities", Some(&capabilities(sources)));
    let methods = methods_for(sources);
    let methods: Vec<&str> = methods.keys().map(String::as_str).collect();
    put(&mut hello, "methods", Some(&methods));
    if methods.contains(&"files.stat") {
        put(&mut hello, "fileFields", Some(&FILE_FIELDS));
    }
    let host_readings = host_reading_methods_of(&methods);
    put(
        &mut hello,
        "hostReadingMethods",
        Some(&host_readings).filter(|names| !names.is_empty()),
    );
    if sources.control.is_some() && sources.admissions().is_some() {
        let fields = admissions::admit_fields(sources.bridges_collaboration());
        put(&mut hello, "admitFields", Some(&fields));
    }
    put(
        &mut hello,
        "hookFields",
        sources.hooks.as_ref().map(|_| HOOK_FIELDS).as_ref(),
    );
    Ok(Json::Object(hello))
}

/// `...(value === undefined ? {} : { [key]: value })`.
fn put(object: &mut JsonObject, key: &str, value: Option<&impl serde::Serialize>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), json::to_value(value));
    }
}

/// Those a model brings, each from its own source, then the ones this daemon was started with.
fn capabilities(sources: &MethodSources) -> Vec<DaemonCapability> {
    use DaemonCapability as C;
    let from_models = |name: DaemonCapability| {
        name.as_str().starts_with("operator.")
            || matches!(
                name,
                C::RunsAdmit
                    | C::AdmissionsGet
                    | C::AdmissionsReconcile
                    | C::RunsContinue
                    | C::ContinuationsGet
                    | C::ContinuationsReconcile
                    | C::WorkflowsValidateInputs
                    | C::InputsLive
                    | C::InputsRevise
                    | C::InputsRevisionPending
                    | C::InputsReplaceRevision
            )
    };
    let control = sources.control.is_some();
    let mounted = |name: &&str| {
        let reads = sources.operator_reads.as_ref();
        reads.is_some_and(|reads| reads.methods.contains(name))
    };
    let commands = operator::mutations(sources);
    let host = sources.host_resource_read.as_ref().map(|_| "operator.hostResources");
    let reads = (OPERATOR_METHODS.iter().copied()).filter(|name| *name != "operator.hostResources" && mounted(name));
    let operator = (commands.keys().map(String::as_str))
        .chain(host)
        .chain(reads)
        .filter_map(capability);
    let admits = control && sources.admissions().is_some();
    let continues = sources.continuations().is_some();
    let revises = sources.revisions().is_some();
    let live = (sources.control.as_ref()).is_some_and(|control| control.supports_live_inputs());
    let before = [
        (continues, C::ContinuationsGet),
        (control && continues, C::RunsContinue),
        (control && continues, C::ContinuationsReconcile),
        (admits, C::RunsAdmit),
        (admits, C::AdmissionsGet),
        (admits, C::AdmissionsReconcile),
    ];
    let given = sources.capabilities.iter().copied().filter(|name| !from_models(*name));
    let after = [
        (revises, C::InputsRevisionPending),
        (revises, C::InputsRevise),
        (revises, C::InputsReplaceRevision),
        (live, C::InputsLive),
        (sources.workflow_inputs.is_some(), C::WorkflowsValidateInputs),
    ];
    let on = |(on, name): (bool, C)| on.then_some(name);
    announced_capabilities(
        operator
            .chain(before.into_iter().filter_map(on))
            .chain(given)
            .chain(after.into_iter().filter_map(on)),
    )
}

/// The capability a method's name is, for the methods that are one.
fn capability(name: &str) -> Option<DaemonCapability> {
    json::from_value(Json::from(name)).ok()
}
