//! Generated from packages/protocol/src/operator-reads.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::live_input::LiveInputView;
use super::status::DisplayStatus;
use super::workflow_inputs::{ValidationResultView, WorkflowInputSchemaView};
use orrery_model::generated::model_elicitation::ElicitationForm;
use orrery_model::generated::model_request::RequestSource;
use orrery_model::generated::model_run::RunOverrides;

pub const OPERATOR_PAGE_SIZE: i64 = 50;

pub const OPERATOR_MAX_PAGE_SIZE: i64 = 100;

pub const OPERATOR_MAX_RESULT_BYTES: i64 = 262_144;

pub const OPERATOR_CONTENT_BYTES: i64 = 16_384;

/// Bytes in one operator row; a larger row is replaced by its identity and `omitted`.
pub const OPERATOR_ROW_BYTES: i64 = 12_288;

/// Marks an agent question (#1133) whose row is over `OPERATOR_ROW_BYTES`: its form and live
/// target are left out, so it cannot be answered here and is answered in the app.
pub const OPERATOR_QUESTION_IN_APP: &str = "question-answer-in-app";

/// Methods added after protocol 2.36, which `operations` leaves out so a client from before 2.37
/// can still parse discovery for a full grant (its schema caps the list at 100). Every new method
/// goes here, behind a flag or not: one that is missing makes discovery fail for an owner, and the
/// app cannot connect without it. `packages/cli/test/discovery-every-flag.test.ts` starts a daemon
/// with every flag on and fails when the legacy list differs from the one with every flag off.
pub const DISCOVERY_ADDED_AFTER_2_36: &[&str] = &[
    "templates.delete",
    "workflowDrafts.deleteWorkflow",
    "workflowDrafts.renameWorkflow",
    "templates.rename",
    "memory.list",
    "memory.get",
    "memory.add",
    "memory.supersede",
    "memory.pin",
    "memory.unpin",
    "memory.forget",
    "memory.digest",
    "memory.accept",
    "memory.reject",
    "memory.undo",
    "memory.declinePin",
    "memory.history",
    "remotes.binding",
    "remotes.tailnetBinding",
    "runs.liveSession",
    "runs.controlSession",
    "runs.restoreFiles",
    "operator.hostResources",
    "operator.commandStatus",
    "coordinator.threads.list",
    "coordinator.threads.get",
    "coordinator.threads.open",
    "coordinator.threads.close",
    "coordinator.send",
    "coordinator.cancelTurn",
    "coordinator.stop",
    "coordinator.tools.list",
    "coordinator.tools.call",
    "coordinator.actions.list",
    "coordinator.actions.decide",
    "coordinator.mandates.list",
    "coordinator.mandates.revoke",
    "coordinator.watches.cancel",
    "operator.liveSession",
    "operator.controlSession",
    "coordinator.daemons.list",
    "coordinator.relay.offer",
    "coordinator.relay.result",
    "coordinator.relay.credential",
    "peers.join",
    "peers.send",
    "peers.inbox",
    "peers.ack",
    "dashboard.session",
    "dashboard.overview",
    "dashboard.runs",
    "dashboard.run",
    "dashboard.attention",
    "dashboard.agents",
    "dashboard.watch",
    "dashboard.fleet",
    "dashboard.status",
    "dashboard.sessions.list",
    "dashboard.sessions.revoke",
    "dashboard.signin.pending",
    "dashboard.signin.approve",
    "dashboard.signin.deny",
    "ui.catalog",
    "ui.views.validate",
    "ui.views.list",
    "ui.views.get",
    "ui.views.save",
    "ui.views.activate",
    "ui.views.pin",
    "ui.views.unpin",
    "ui.views.rename",
    "ui.views.delete",
    "ui.data.query",
    "ui.feedback.list",
    "ui.feedback.add",
    "ui.feedback.resolve",
    "peers.participants.list",
    "peers.messages.list",
    "peers.messages.get",
    "peers.messages.cancel",
    "peers.steer",
    "peers.bridge.participants",
    "peers.bridge.mirror",
    "peers.bridge.closeMirror",
    "peers.bridge.claim",
    "peers.bridge.confirm",
    "peers.bridge.release",
    "peers.bridge.send",
    "peers.bridge.counterparts",
    "hooks.list",
    "hooks.get",
    "hooks.trust",
    "hooks.revoke",
    "hooks.test",
    "hooks.deliveries.list",
    "hooks.deliveries.retry",
    "devices.pairBegin",
    "devices.pairConfirm",
    "devices.list",
    "devices.rename",
    "devices.revoke",
    "devices.setPolicy",
    "devices.setMode",
    "triggers.list",
    "triggers.get",
    "triggers.setEnabled",
    "triggers.settleEffect",
    "intake.list",
    "intake.get",
    "evals.suites.list",
    "evals.experiments.list",
    "evals.experiments.get",
    "evals.trials.list",
    "evals.plan",
    "evals.start",
    "evals.cancel",
    "evals.regrade",
    "evals.suites.get",
    "evals.suites.choices",
    "evals.suites.check",
    "evals.suites.save",
    "evals.cases.fromRun",
    "files.stat",
    "files.read",
    "files.list",
    "dashboard.files",
    "usage.summary",
];

/// Permissions added after protocol 2.194, which `scope.permissions` leaves out. Every new one goes here.
pub const PERMISSIONS_ADDED_AFTER_2_194: &[&str] = &["files.read"];

pub const OPERATOR_METHODS: &[&str] = &[
    "operator.discover",
    "operator.page",
    "operator.config",
    "operator.preflight",
    "operator.artifact",
    "operator.hostResources",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorTarget {
    pub workspace_id: String,
    pub instance_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorScope {
    pub runs: OperatorScopeRuns,
    pub workflows: OperatorScopeWorkflows,
    /// The permissions this principal holds, as a client before 2.195 knows them: without those added
    /// since (`PERMISSIONS_ADDED_AFTER_2_194`), because its schema refuses a list of more than 32 and an
    /// owner with every flag on held exactly that many.
    pub permissions: Vec<String>,
    /// Every permission it holds (2.195, #2539). Absent from an older daemon: `discoveredPermissions`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_permissions: Option<Vec<String>>,
}

impl OperatorScope {
    /// The fields without a default. The others have theirs.
    pub fn new(runs: OperatorScopeRuns, workflows: OperatorScopeWorkflows, permissions: Vec<String>) -> Self {
        Self {
            runs,
            workflows,
            permissions,
            all_permissions: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorDiscovery {
    pub orca_version: Option<String>,
    pub target: OperatorTarget,
    pub protocol: OperatorDiscoveryProtocol,
    /// The release the daemon runs. Sent under its old name too (legacy-wire.ts).
    pub orrery_version: String,
    pub principal_id: String,
    pub scope: OperatorScope,
    /// The methods this principal may call, as a client before 2.37 knows them: every permitted
    /// method except those added after 2.36 (`DISCOVERY_ADDED_AFTER_2_36`), so the list stays within
    /// the 100 an earlier client's schema accepts. A complete, authorized set, never a truncation.
    pub operations: Vec<String>,
    /// Every method this principal may call (2.37, #1378). Absent from an older daemon. A client
    /// reads it through `discoveredOperations`, which falls back to `operations`.
    pub all_operations: Option<Vec<String>>,
    /// Those of them that take the optional `protocol` parameter naming the protocol the caller reads
    /// the host snapshot in, as `hello.hostReadingMethods` lists them (2.200, #1819). Absent from a
    /// daemon without the parameter, which refuses it.
    pub host_reading_methods: Option<Vec<String>>,
    pub collections: Vec<String>,
    pub as_of: String,
}

impl Serialize for OperatorDiscovery {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.orca_version {
            map.serialize_entry("orcaVersion", value)?;
        }
        map.serialize_entry("target", &self.target)?;
        map.serialize_entry("protocol", &self.protocol)?;
        map.serialize_entry("orreryVersion", &self.orrery_version)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.serialize_entry("authentication", "credential")?;
        map.serialize_entry("scope", &self.scope)?;
        map.serialize_entry("operations", &self.operations)?;
        if let Some(value) = &self.all_operations {
            map.serialize_entry("allOperations", value)?;
        }
        if let Some(value) = &self.host_reading_methods {
            map.serialize_entry("hostReadingMethods", value)?;
        }
        map.serialize_entry("collections", &self.collections)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl OperatorDiscovery {
    pub const AUTHENTICATION: &'static str = "credential";
}

impl OperatorDiscovery {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target: OperatorTarget,
        protocol: OperatorDiscoveryProtocol,
        orrery_version: String,
        principal_id: String,
        scope: OperatorScope,
        operations: Vec<String>,
        collections: Vec<String>,
        as_of: String,
    ) -> Self {
        Self {
            orca_version: None,
            target,
            protocol,
            orrery_version,
            principal_id,
            scope,
            operations,
            all_operations: None,
            host_reading_methods: None,
            collections,
            as_of,
        }
    }
}

orrery_schema::string_enum! {
    pub enum OperatorCollection {
        Runs = "runs",
        Steps = "steps",
        Children = "children",
        Events = "events",
        Inputs = "inputs",
        Artifacts = "artifacts",
        Workflows = "workflows",
        Graph = "graph",
        Requests = "requests",
        Items = "items",
        Provenance = "provenance",
        Choices = "choices",
        Agents = "agents",
        Plans = "plans",
        PlanItems = "planItems",
        Schedule = "schedule",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorPageParams {
    pub target: OperatorTarget,
    pub collection: OperatorCollection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// `runs` only (2.84): keep the runs whose display status is one of these.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<DisplayStatus>>,
    /// `plans` (one plan), `planItems` and `schedule` (required there): a plan's id or key (2.84).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    /// `schedule` only (2.84): one work item, by id or slug, with the scheduler's account of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub limit: i64,
}

impl OperatorPageParams {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, collection: OperatorCollection) -> Self {
        Self {
            target,
            collection,
            run_id: None,
            workflow_id: None,
            workflow_version: None,
            step_run_id: None,
            request_id: None,
            status: None,
            plan_id: None,
            item_id: None,
            cursor: None,
            limit: 50,
        }
    }
}

/// Text here must come from the public sensitivity projection, never protected execution material.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorRow {
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_pack: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<OperatorRowOptions>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveInputView>,
    /// A durable gate's presentation revision (2.125, #474), as `OpenInputView.presentationRevision`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_revision: Option<String>,
    /// An agent's question (#1133): the form its live answer must fit, as the run recorded it.
    /// The answer is `encodeElicitationAnswer`'s JSON, sent as `operator.answer`'s `optionId`.
    /// A daemon from before this field sends none, and an older client strips it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<ElicitationForm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_boundary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    /// A work item's slug, or a plan's, decision's or risk's key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    /// The host an agent is spawned on: `local`, or a configured host's id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    /// Where the scheduler put a work item: `ready`, `running`, `waiting`, `held`, `unschedulable`, `done`, `failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<String>,
    /// A work item's open-risk exposure, or a risk's own level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
    /// Work items the row names: those a work item depends on, those a decision blocks, those a
    /// risk affects. At most 100; past that `omitted` says `more-work-items`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_ids: Option<Vec<String>>,
    /// Named counts: a plan's items per classification, an agent's or the daemon's sessions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<IndexMap<String, i64>>,
    /// The scheduler's own lines for why a work item is where it is (untrusted plan text).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasons: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted: Option<Vec<String>>,
}

impl OperatorRow {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, kind: String) -> Self {
        Self {
            id,
            kind,
            run_id: None,
            step_run_id: None,
            node_id: None,
            workflow_id: None,
            workflow_version: None,
            workflow_revision: None,
            config_generation: None,
            parent_run_id: None,
            child_run_id: None,
            request_id: None,
            work_item_id: None,
            artifact_id: None,
            agent_id: None,
            model_id: None,
            template_id: None,
            template_pack: None,
            source: None,
            from: None,
            to: None,
            seq: None,
            attempt: None,
            status: None,
            error_code: None,
            at: None,
            text: None,
            options: None,
            live: None,
            presentation_revision: None,
            form: None,
            version: None,
            media_type: None,
            size: None,
            content_hash: None,
            expected_boundary: None,
            plan_id: None,
            slug: None,
            host_id: None,
            classification: None,
            risk_level: None,
            work_item_ids: None,
            counts: None,
            reasons: None,
            omitted: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorPageResult {
    pub target: OperatorTarget,
    pub items: Vec<OperatorRow>,
    pub as_of: String,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub truncated: bool,
    pub restart_required: bool,
}

impl OperatorPageResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: OperatorTarget,
        items: Vec<OperatorRow>,
        as_of: String,
        revision: String,
        truncated: bool,
        restart_required: bool,
    ) -> Self {
        Self {
            target,
            items,
            as_of,
            revision,
            next_cursor: None,
            truncated,
            restart_required,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorConfig {
    pub target: OperatorTarget,
    pub active_generation: String,
    pub active_revision: String,
    pub saved_revision: String,
    pub state: OperatorConfigState,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorPreflightParams {
    pub target: OperatorTarget,
    pub purpose: OperatorPreflightParamsPurpose,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_workflow_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_config_generation: Option<String>,
    pub vars: IndexMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
    /// Public draft fields; the server supplies the provisional Request identity and defaults.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<OperatorPreflightParamsRequest>,
}

impl OperatorPreflightParams {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, purpose: OperatorPreflightParamsPurpose) -> Self {
        Self {
            target,
            purpose,
            workflow_id: None,
            workflow_version: None,
            expected_workflow_revision: None,
            expected_config_generation: None,
            vars: IndexMap::new(),
            overrides: None,
            request: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorLaunchChoice {
    pub value: String,
    pub source: String,
}

/// Resolved metadata only: no host, prompt, partial body, input value or executable configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorLaunchSelection {
    pub node_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub agent: OperatorLaunchChoice,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<OperatorLaunchChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<OperatorLaunchSelectionTemplate>,
    /// The step's resolved MCP servers and skills (#335): ids, the scope each came from, and a
    /// skill's version and content digest. Never a definition, argument or environment value.
    /// Optional within protocol 2: a daemon from before #335 sends none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<OperatorLaunchSelectionCapabilities>,
}

impl OperatorLaunchSelection {
    /// The fields without a default. The others have theirs.
    pub fn new(node_id: String, agent: OperatorLaunchChoice) -> Self {
        Self {
            node_id,
            role: None,
            agent,
            model: None,
            template: None,
            capabilities: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorPreflightResult {
    pub target: OperatorTarget,
    pub workflow_id: String,
    pub workflow_version: String,
    pub expected_workflow_revision: String,
    pub expected_config_generation: String,
    pub validation: ValidationResultView,
    /// Exact checked declaration; null confirms no declaration, absent is a legacy peer.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub input_schema: Option<Option<WorkflowInputSchemaView>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selections: Option<Vec<OperatorLaunchSelection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_workflow: Option<OperatorLaunchChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_pack: Option<OperatorLaunchChoice>,
    pub as_of: String,
}

impl OperatorPreflightResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: OperatorTarget,
        workflow_id: String,
        workflow_version: String,
        expected_workflow_revision: String,
        expected_config_generation: String,
        validation: ValidationResultView,
        as_of: String,
    ) -> Self {
        Self {
            target,
            workflow_id,
            workflow_version,
            expected_workflow_revision,
            expected_config_generation,
            validation,
            input_schema: None,
            selections: None,
            item_workflow: None,
            template_pack: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorArtifactParams {
    pub target: OperatorTarget,
    pub run_id: String,
    pub artifact_id: String,
    pub max_bytes: i64,
}

impl OperatorArtifactParams {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, run_id: String, artifact_id: String) -> Self {
        Self {
            target,
            run_id,
            artifact_id,
            max_bytes: 16384,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorArtifactResult {
    pub target: OperatorTarget,
    pub artifact: OperatorRow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted: Option<OperatorArtifactResultOmitted>,
    pub as_of: String,
}

impl OperatorArtifactResult {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, artifact: OperatorRow, as_of: String) -> Self {
        Self {
            target,
            artifact,
            text: None,
            omitted: None,
            as_of,
        }
    }
}

pub type OperatorId = String;

orrery_schema::string_enum! {
    pub enum OperatorScopeRuns {
        Owned = "owned",
        All = "all",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperatorScopeWorkflows {
    /// "*"
    All,
    List(Vec<String>),
}

impl Serialize for OperatorScopeWorkflows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => "*".serialize(serializer),
            Self::List(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for OperatorScopeWorkflows {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value == "*" {
            return Ok(Self::All);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("OperatorScopeWorkflows"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorDiscoveryProtocol {
    pub major: i64,
    pub minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorRowOptions {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive: Option<bool>,
}

impl OperatorRowOptions {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, label: String) -> Self {
        Self {
            id,
            label,
            destructive: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum OperatorConfigState {
        Active = "active",
        Pending = "pending",
        RestartRequired = "restart-required",
        Invalid = "invalid",
    }
}

orrery_schema::string_enum! {
    pub enum OperatorPreflightParamsPurpose {
        Request = "request",
        Workflow = "workflow",
    }
}

/// Public draft fields; the server supplies the provisional Request identity and defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorPreflightParamsRequest {
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<RequestSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
}

impl OperatorPreflightParamsRequest {
    /// The fields without a default. The others have theirs.
    pub fn new(title: String, body: String) -> Self {
        Self {
            title,
            body,
            source: None,
            labels: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorLaunchSelectionTemplate {
    pub value: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

impl OperatorLaunchSelectionTemplate {
    /// The fields without a default. The others have theirs.
    pub fn new(value: String, source: String) -> Self {
        Self {
            value,
            source,
            revision: None,
        }
    }
}

/// The step's resolved MCP servers and skills (#335): ids, the scope each came from, and a
/// skill's version and content digest. Never a definition, argument or environment value.
/// Optional within protocol 2: a daemon from before #335 sends none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorLaunchSelectionCapabilities {
    pub mcp_servers: Vec<OperatorLaunchSelectionCapabilitiesMcpServers>,
    pub skills: Vec<OperatorLaunchSelectionCapabilitiesSkills>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorLaunchSelectionCapabilitiesMcpServers {
    pub id: String,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorLaunchSelectionCapabilitiesSkills {
    pub id: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

impl OperatorLaunchSelectionCapabilitiesSkills {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, source: String) -> Self {
        Self {
            id,
            source,
            version: None,
            digest: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum OperatorArtifactResultOmitted {
        Binary = "binary",
        TooLarge = "tooLarge",
        Sensitive = "sensitive",
    }
}

/// `OperatorIdSchema`
pub static OPERATOR_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 641);
/// `OperatorTargetSchema`
pub static OPERATOR_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 642);
/// `OperatorScopeSchema`
pub static OPERATOR_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 650);
/// `OperatorDiscoverySchema`
pub static OPERATOR_DISCOVERY_SCHEMA: Schema = Schema::at(&super::GRAPH, 661);
/// `OperatorCollectionSchema`
pub static OPERATOR_COLLECTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 662);
/// `OperatorPageParamsSchema`
pub static OPERATOR_PAGE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 670);
/// `OperatorRowSchema`
pub static OPERATOR_ROW_SCHEMA: Schema = Schema::at(&super::GRAPH, 686);
/// `OperatorPageResultSchema`
pub static OPERATOR_PAGE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 690);
/// `OperatorConfigSchema`
pub static OPERATOR_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 691);
/// `OperatorPreflightParamsSchema`
pub static OPERATOR_PREFLIGHT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 696);
/// `OperatorLaunchChoiceSchema`
pub static OPERATOR_LAUNCH_CHOICE_SCHEMA: Schema = Schema::at(&super::GRAPH, 697);
/// `OperatorLaunchSelectionSchema`
pub static OPERATOR_LAUNCH_SELECTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 707);
/// `OperatorPreflightResultSchema`
pub static OPERATOR_PREFLIGHT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 712);
/// `OperatorArtifactParamsSchema`
pub static OPERATOR_ARTIFACT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 715);
/// `OperatorArtifactResultSchema`
pub static OPERATOR_ARTIFACT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 718);
orrery_schema::parsed!(OperatorTarget, OPERATOR_TARGET_SCHEMA);
orrery_schema::parsed!(OperatorScope, OPERATOR_SCOPE_SCHEMA);
orrery_schema::parsed!(OperatorDiscovery, OPERATOR_DISCOVERY_SCHEMA);
orrery_schema::parsed!(OperatorPageParams, OPERATOR_PAGE_PARAMS_SCHEMA);
orrery_schema::parsed!(OperatorRow, OPERATOR_ROW_SCHEMA);
orrery_schema::parsed!(OperatorPageResult, OPERATOR_PAGE_RESULT_SCHEMA);
orrery_schema::parsed!(OperatorConfig, OPERATOR_CONFIG_SCHEMA);
orrery_schema::parsed!(OperatorPreflightParams, OPERATOR_PREFLIGHT_PARAMS_SCHEMA);
orrery_schema::parsed!(OperatorLaunchChoice, OPERATOR_LAUNCH_CHOICE_SCHEMA);
orrery_schema::parsed!(OperatorLaunchSelection, OPERATOR_LAUNCH_SELECTION_SCHEMA);
orrery_schema::parsed!(OperatorPreflightResult, OPERATOR_PREFLIGHT_RESULT_SCHEMA);
orrery_schema::parsed!(OperatorArtifactParams, OPERATOR_ARTIFACT_PARAMS_SCHEMA);
orrery_schema::parsed!(OperatorArtifactResult, OPERATOR_ARTIFACT_RESULT_SCHEMA);
