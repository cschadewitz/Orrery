//! Generated from packages/core/src/model/request.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::model_plan::{DecisionInput, RiskInput, StoredDependencyRef, WorkItemPriority};
use super::model_run::{RunCoordinator, RunOverrides};

/// Legacy v1 correlation name, reserved against caller spoofing; new launches use out-of-band metadata.
pub const SUBMISSION_CORRELATION_VAR: &str = "__orcaAdmissionId";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RequestSource {
    Manual(RequestSourceManual),
    Issue(RequestSourceIssue),
    KeplerTask(RequestSourceKeplerTask),
    T3codeThread(RequestSourceT3codeThread),
    AcpSession(RequestSourceAcpSession),
    Api(RequestSourceApi),
}

impl<'de> Deserialize<'de> for RequestSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("manual") => types::read(value).map(Self::Manual),
            Some("issue") => types::read(value).map(Self::Issue),
            Some("kepler-task") => types::read(value).map(Self::KeplerTask),
            Some("t3code-thread") => types::read(value).map(Self::T3codeThread),
            Some("acp-session") => types::read(value).map(Self::AcpSession),
            Some("api") => types::read(value).map(Self::Api),
            _ => Err(types::unknown_tag("RequestSource", "kind", &value)),
        }
    }
}

impl RequestSource {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Manual(_) => "manual",
            Self::Issue(_) => "issue",
            Self::KeplerTask(_) => "kepler-task",
            Self::T3codeThread(_) => "t3code-thread",
            Self::AcpSession(_) => "acp-session",
            Self::Api(_) => "api",
        }
    }
}

impl From<RequestSourceManual> for RequestSource {
    fn from(value: RequestSourceManual) -> Self {
        Self::Manual(value)
    }
}

impl From<RequestSourceIssue> for RequestSource {
    fn from(value: RequestSourceIssue) -> Self {
        Self::Issue(value)
    }
}

impl From<RequestSourceKeplerTask> for RequestSource {
    fn from(value: RequestSourceKeplerTask) -> Self {
        Self::KeplerTask(value)
    }
}

impl From<RequestSourceT3codeThread> for RequestSource {
    fn from(value: RequestSourceT3codeThread) -> Self {
        Self::T3codeThread(value)
    }
}

impl From<RequestSourceAcpSession> for RequestSource {
    fn from(value: RequestSourceAcpSession) -> Self {
        Self::AcpSession(value)
    }
}

impl From<RequestSourceApi> for RequestSource {
    fn from(value: RequestSourceApi) -> Self {
        Self::Api(value)
    }
}

/// A new Request, never a caller-selected association or execution identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionCommand {
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<RequestSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_workflow_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_config_generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
    /// The coordinator thread and action the Request's run is admitted through (#1893): recorded on
    /// the run, never authority. Taken only by the operator Request command (`operator.submitRequest`),
    /// never by `requests.submit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinator>,
}

impl SubmissionCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(title: String, body: String) -> Self {
        Self {
            title,
            body,
            source: None,
            labels: None,
            workflow_id: None,
            workflow_version: None,
            expected_workflow_revision: None,
            expected_config_generation: None,
            vars: None,
            overrides: None,
            coordinator: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum RequestStatus {
        New = "new",
        Decomposing = "decomposing",
        InProgress = "in-progress",
        Blocked = "blocked",
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    pub title: String,
    pub body: String,
    pub source: RequestSource,
    pub status: RequestStatus,
    /// Program-level run driving this request, once started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_run_id: Option<String>,
    pub labels: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl Request {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        title: String,
        body: String,
        source: RequestSource,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            title,
            body,
            source,
            status: RequestStatus::New,
            program_run_id: None,
            labels: Vec::new(),
            created_at,
            updated_at,
        }
    }
}

orrery_schema::string_enum! {
    pub enum WorkItemKind {
        Epic = "epic",
        Feature = "feature",
        Task = "task",
        Spike = "spike",
    }
}

orrery_schema::string_enum! {
    pub enum WorkItemStatus {
        Pending = "pending",
        Ready = "ready",
        InProgress = "in-progress",
        Blocked = "blocked",
        Done = "done",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItem {
    pub id: String,
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// Stable, human-readable key from the decomposition (e.g. "auth-api"). Used in artifact paths and branch names.
    pub slug: String,
    pub title: String,
    pub description: String,
    pub kind: WorkItemKind,
    pub acceptance_criteria: Vec<String>,
    /// Dependency references as written in the decomposition (see `parseDependencyRef`).
    /// Once the item is registered in a Plan, `Dependency` records are the source of truth.
    pub depends_on: Vec<StoredDependencyRef>,
    /// Workflow to run for this item; defaults to the program's `itemWorkflow`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    /// Repository / workspace hints for the workspace provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    pub status: WorkItemStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<String>,
    /// Plan this item is tracked in (set by `custom:plan-register`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    pub priority: WorkItemPriority,
    /// Artifact kind -> newest artifact id produced by this item's runs. Drives stage-level dependencies.
    pub produced: IndexMap<String, String>,
    /// Why the item is not being dispatched right now (waiting on another request, held for risk, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deferred_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl WorkItem {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        request_id: String,
        slug: String,
        title: String,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            request_id,
            parent_id: None,
            slug,
            title,
            description: String::new(),
            kind: WorkItemKind::Task,
            acceptance_criteria: Vec::new(),
            depends_on: Vec::new(),
            workflow_id: None,
            repo: None,
            status: WorkItemStatus::Pending,
            run_id: None,
            estimate: None,
            plan_id: None,
            priority: WorkItemPriority::Normal,
            produced: IndexMap::new(),
            deferred_reason: None,
            created_at,
            updated_at,
        }
    }
}

/// The shape Orrery expects in a `decomposition` artifact's front matter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecompositionItem {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub kind: WorkItemKind,
    pub acceptance_criteria: Vec<String>,
    pub depends_on: Vec<StoredDependencyRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<String>,
    pub priority: WorkItemPriority,
    /// Risk keys (declared in `risks`) this item is exposed to.
    pub risks: Vec<String>,
}

impl DecompositionItem {
    /// The fields without a default. The others have theirs.
    pub fn new(slug: String, title: String) -> Self {
        Self {
            slug,
            title,
            description: String::new(),
            kind: WorkItemKind::Task,
            acceptance_criteria: Vec::new(),
            depends_on: Vec::new(),
            parent: None,
            repo: None,
            workflow: None,
            estimate: None,
            priority: WorkItemPriority::Normal,
            risks: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Decomposition {
    pub items: Vec<DecompositionItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    /// Risks the planner already sees; refined later by the risk assessment step.
    pub risks: Vec<RiskInput>,
    /// Decisions that must be made before some items can start (`blocks` lists their slugs).
    pub decisions: Vec<DecisionInput>,
}

impl Decomposition {
    /// The fields without a default. The others have theirs.
    pub fn new(items: Vec<DecompositionItem>) -> Self {
        Self {
            items,
            rationale: None,
            risks: Vec::new(),
            decisions: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RequestSourceManual {}

impl Serialize for RequestSourceManual {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "manual")?;
        map.end()
    }
}

impl RequestSourceManual {
    pub const KIND: &'static str = "manual";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RequestSourceIssue {
    pub url: String,
    pub provider: Option<String>,
}

impl Serialize for RequestSourceIssue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "issue")?;
        map.serialize_entry("url", &self.url)?;
        if let Some(value) = &self.provider {
            map.serialize_entry("provider", value)?;
        }
        map.end()
    }
}

impl RequestSourceIssue {
    pub const KIND: &'static str = "issue";
}

impl RequestSourceIssue {
    /// The fields without a default. The others have theirs.
    pub fn new(url: String) -> Self {
        Self { url, provider: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestSourceKeplerTask {
    pub task_id: String,
    pub task_dir: Option<String>,
}

impl Serialize for RequestSourceKeplerTask {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "kepler-task")?;
        map.serialize_entry("taskId", &self.task_id)?;
        if let Some(value) = &self.task_dir {
            map.serialize_entry("taskDir", value)?;
        }
        map.end()
    }
}

impl RequestSourceKeplerTask {
    pub const KIND: &'static str = "kepler-task";
}

impl RequestSourceKeplerTask {
    /// The fields without a default. The others have theirs.
    pub fn new(task_id: String) -> Self {
        Self {
            task_id,
            task_dir: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestSourceT3codeThread {
    pub thread_id: String,
    pub project_id: Option<String>,
}

impl Serialize for RequestSourceT3codeThread {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "t3code-thread")?;
        map.serialize_entry("threadId", &self.thread_id)?;
        if let Some(value) = &self.project_id {
            map.serialize_entry("projectId", value)?;
        }
        map.end()
    }
}

impl RequestSourceT3codeThread {
    pub const KIND: &'static str = "t3code-thread";
}

impl RequestSourceT3codeThread {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String) -> Self {
        Self {
            thread_id,
            project_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestSourceAcpSession {
    pub session_id: String,
}

impl Serialize for RequestSourceAcpSession {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "acp-session")?;
        map.serialize_entry("sessionId", &self.session_id)?;
        map.end()
    }
}

impl RequestSourceAcpSession {
    pub const KIND: &'static str = "acp-session";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestSourceApi {
    pub client_id: Option<String>,
}

impl Serialize for RequestSourceApi {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "api")?;
        if let Some(value) = &self.client_id {
            map.serialize_entry("clientId", value)?;
        }
        map.end()
    }
}

impl RequestSourceApi {
    pub const KIND: &'static str = "api";
}

/// `RequestSourceSchema`
pub static REQUEST_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2020);
/// `SubmissionCommandSchema`
pub static SUBMISSION_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 2025);
/// `RequestStatusSchema`
pub static REQUEST_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2026);
/// `RequestSchema`
pub static REQUEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2029);
/// `WorkItemKindSchema`
pub static WORK_ITEM_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 2030);
/// `WorkItemStatusSchema`
pub static WORK_ITEM_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2031);
/// `WorkItemSchema`
pub static WORK_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2038);
/// `DecompositionItemSchema`
pub static DECOMPOSITION_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2041);
/// `DecompositionSchema`
pub static DECOMPOSITION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2045);
orrery_schema::parsed!(RequestSource, REQUEST_SOURCE_SCHEMA);
orrery_schema::parsed!(SubmissionCommand, SUBMISSION_COMMAND_SCHEMA);
orrery_schema::parsed!(Request, REQUEST_SCHEMA);
orrery_schema::parsed!(WorkItem, WORK_ITEM_SCHEMA);
orrery_schema::parsed!(DecompositionItem, DECOMPOSITION_ITEM_SCHEMA);
orrery_schema::parsed!(Decomposition, DECOMPOSITION_SCHEMA);
