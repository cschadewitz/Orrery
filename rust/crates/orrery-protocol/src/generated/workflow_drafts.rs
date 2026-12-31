//! Generated from packages/protocol/src/workflow-drafts.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::config::ConfigApplyResult;

/// Every kind of `WorkflowCreateSourceSchema`, for `listNew`'s `sources`.
pub const WORKFLOW_CREATE_SOURCES: &[&str] = &["blank", "workflow", "starter", "run"];

/// The draft reads; every other method in the table writes.
pub const WORKFLOW_DRAFT_READ_METHODS: &[&str] = &["workflowDrafts.get", "workflowDrafts.listNew"];

/// One step into a nested inline graph. A `loop`'s body has no branch; a `parallel` node's
/// named branch is `branch`; a `parallel` node's `forEach` body is `forEach: true`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftGraphStep {
    pub node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_each: bool,
}

impl DraftGraphStep {
    /// The fields without a default. The others have theirs.
    pub fn new(node: String) -> Self {
        Self {
            node,
            branch: None,
            for_each: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftCapabilitySelection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftCapabilityScope {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<DraftCapabilitySelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<DraftCapabilitySelection>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum DraftOperation {
    AddNode(DraftOperationAddNode),
    InsertNode(DraftOperationInsertNode),
    UpdateNode(DraftOperationUpdateNode),
    RenameNode(DraftOperationRenameNode),
    ChangeType(DraftOperationChangeType),
    RemoveNode(DraftOperationRemoveNode),
    MoveNode(DraftOperationMoveNode),
    AddEdge(DraftOperationAddEdge),
    UpdateEdge(DraftOperationUpdateEdge),
    RemoveEdge(DraftOperationRemoveEdge),
    SetStart(DraftOperationSetStart),
    SetWorkflow(DraftOperationSetWorkflow),
    Place(DraftOperationPlace),
    Unpin(DraftOperationUnpin),
    Tidy(DraftOperationTidy),
}

impl<'de> Deserialize<'de> for DraftOperation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("op").and_then(Value::as_str) {
            Some("addNode") => types::read(value).map(Self::AddNode),
            Some("insertNode") => types::read(value).map(Self::InsertNode),
            Some("updateNode") => types::read(value).map(Self::UpdateNode),
            Some("renameNode") => types::read(value).map(Self::RenameNode),
            Some("changeType") => types::read(value).map(Self::ChangeType),
            Some("removeNode") => types::read(value).map(Self::RemoveNode),
            Some("moveNode") => types::read(value).map(Self::MoveNode),
            Some("addEdge") => types::read(value).map(Self::AddEdge),
            Some("updateEdge") => types::read(value).map(Self::UpdateEdge),
            Some("removeEdge") => types::read(value).map(Self::RemoveEdge),
            Some("setStart") => types::read(value).map(Self::SetStart),
            Some("setWorkflow") => types::read(value).map(Self::SetWorkflow),
            Some("place") => types::read(value).map(Self::Place),
            Some("unpin") => types::read(value).map(Self::Unpin),
            Some("tidy") => types::read(value).map(Self::Tidy),
            _ => Err(types::unknown_tag("DraftOperation", "op", &value)),
        }
    }
}

impl DraftOperation {
    pub fn op(&self) -> &'static str {
        match self {
            Self::AddNode(_) => "addNode",
            Self::InsertNode(_) => "insertNode",
            Self::UpdateNode(_) => "updateNode",
            Self::RenameNode(_) => "renameNode",
            Self::ChangeType(_) => "changeType",
            Self::RemoveNode(_) => "removeNode",
            Self::MoveNode(_) => "moveNode",
            Self::AddEdge(_) => "addEdge",
            Self::UpdateEdge(_) => "updateEdge",
            Self::RemoveEdge(_) => "removeEdge",
            Self::SetStart(_) => "setStart",
            Self::SetWorkflow(_) => "setWorkflow",
            Self::Place(_) => "place",
            Self::Unpin(_) => "unpin",
            Self::Tidy(_) => "tidy",
        }
    }
}

impl From<DraftOperationAddNode> for DraftOperation {
    fn from(value: DraftOperationAddNode) -> Self {
        Self::AddNode(value)
    }
}

impl From<DraftOperationInsertNode> for DraftOperation {
    fn from(value: DraftOperationInsertNode) -> Self {
        Self::InsertNode(value)
    }
}

impl From<DraftOperationUpdateNode> for DraftOperation {
    fn from(value: DraftOperationUpdateNode) -> Self {
        Self::UpdateNode(value)
    }
}

impl From<DraftOperationRenameNode> for DraftOperation {
    fn from(value: DraftOperationRenameNode) -> Self {
        Self::RenameNode(value)
    }
}

impl From<DraftOperationChangeType> for DraftOperation {
    fn from(value: DraftOperationChangeType) -> Self {
        Self::ChangeType(value)
    }
}

impl From<DraftOperationRemoveNode> for DraftOperation {
    fn from(value: DraftOperationRemoveNode) -> Self {
        Self::RemoveNode(value)
    }
}

impl From<DraftOperationMoveNode> for DraftOperation {
    fn from(value: DraftOperationMoveNode) -> Self {
        Self::MoveNode(value)
    }
}

impl From<DraftOperationAddEdge> for DraftOperation {
    fn from(value: DraftOperationAddEdge) -> Self {
        Self::AddEdge(value)
    }
}

impl From<DraftOperationUpdateEdge> for DraftOperation {
    fn from(value: DraftOperationUpdateEdge) -> Self {
        Self::UpdateEdge(value)
    }
}

impl From<DraftOperationRemoveEdge> for DraftOperation {
    fn from(value: DraftOperationRemoveEdge) -> Self {
        Self::RemoveEdge(value)
    }
}

impl From<DraftOperationSetStart> for DraftOperation {
    fn from(value: DraftOperationSetStart) -> Self {
        Self::SetStart(value)
    }
}

impl From<DraftOperationSetWorkflow> for DraftOperation {
    fn from(value: DraftOperationSetWorkflow) -> Self {
        Self::SetWorkflow(value)
    }
}

impl From<DraftOperationPlace> for DraftOperation {
    fn from(value: DraftOperationPlace) -> Self {
        Self::Place(value)
    }
}

impl From<DraftOperationUnpin> for DraftOperation {
    fn from(value: DraftOperationUnpin) -> Self {
        Self::Unpin(value)
    }
}

impl From<DraftOperationTidy> for DraftOperation {
    fn from(value: DraftOperationTidy) -> Self {
        Self::Tidy(value)
    }
}

/// Pinned positions, per graph key, per node id, in canvas units at zoom 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DraftLayout {
    pub graphs: IndexMap<String, IndexMap<String, DraftLayoutGraphs>>,
}

/// One validation finding. Every row names where it is, so the panel can jump to it: the
/// graph, and the node or the edge when the finding is about one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftIssue {
    pub severity: DraftIssueSeverity,
    pub message: String,
    /// The validator's own path, for the person who wants to find it in the YAML.
    pub path: String,
    pub graph: Vec<DraftGraphStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge: Option<i64>,
}

impl DraftIssue {
    /// The fields without a default. The others have theirs.
    pub fn new(severity: DraftIssueSeverity, message: String, path: String, graph: Vec<DraftGraphStep>) -> Self {
        Self {
            severity,
            message,
            path,
            graph,
            node: None,
            edge: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftView {
    pub workflow_id: String,
    pub owner: WorkflowDraftViewOwner,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub base: WorkflowDraftViewBase,
    /// The draft's YAML, comments and all.
    pub text: String,
    /// The draft parsed as written, without schema defaults; absent while the YAML does not parse.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub document: Option<Value>,
    pub layout: DraftLayout,
    pub issues: Vec<DraftIssue>,
    /// Text or layout differ from the base.
    pub dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    /// Why publish is refused right now, in a sentence; absent when it is allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publish_blocked: Option<String>,
    /// Protocol 2.38 (#1376): the `custom:\<name>` node types the active configuration has an
    /// executor for - a plugin's, and the planning and program nodes Orrery ships - so the palette
    /// and the type menu can offer them. Absent from an older daemon, or before a configuration
    /// generation is active; a client then offers the built-in types alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_node_types: Option<Vec<String>>,
    /// Protocol 2.30 (#1373): present on a draft of a workflow that has never been published,
    /// made by `workflowDrafts.create`. Its base is empty, and publish creates the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<WorkflowDraftViewCreated>,
}

impl WorkflowDraftView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workflow_id: String,
        owner: WorkflowDraftViewOwner,
        revision: i64,
        created_at: String,
        updated_at: String,
        base: WorkflowDraftViewBase,
        text: String,
        layout: DraftLayout,
        issues: Vec<DraftIssue>,
        dirty: bool,
        can_undo: bool,
        can_redo: bool,
    ) -> Self {
        Self {
            workflow_id,
            owner,
            revision,
            created_at,
            updated_at,
            base,
            text,
            document: None,
            layout,
            issues,
            dirty,
            can_undo,
            can_redo,
            publish_blocked: None,
            custom_node_types: None,
            created: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub workflow_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mutation {
    pub workflow_id: String,
    pub expected_revision: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowDraftGetResult {
    /// The caller's own draft, or somebody else's read-only, or none.
    pub draft: Option<WorkflowDraftView>,
    /// The published layout, so the viewer and a new draft draw the same arrangement.
    pub layout: DraftLayout,
    /// Whether this workflow can be edited here at all, and why not when it cannot.
    pub editable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl WorkflowDraftGetResult {
    /// The fields without a default. The others have theirs.
    pub fn new(layout: DraftLayout, editable: bool) -> Self {
        Self {
            draft: None,
            layout,
            editable,
            reason: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftReview {
    pub revision: i64,
    pub base_version: String,
    pub next_version: String,
    pub base_text: String,
    /// Exactly the bytes publish will write.
    pub text: String,
    /// Binds publish to this preview: draft revision, base file and published text, and every other
    /// file publish writes (`writes`).
    pub review_token: String,
    /// Every file publish writes besides the workflow's text (#1892): a starter's new templates, each
    /// with exactly its bytes, and the layout sidecar as it is now and as publish writes it. Bound by
    /// `reviewToken`. Absent from a daemon before #1892.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub writes: Option<WorkflowDraftReviewWrites>,
}

impl WorkflowDraftReview {
    /// The fields without a default. The others have theirs.
    pub fn new(
        revision: i64,
        base_version: String,
        next_version: String,
        base_text: String,
        text: String,
        review_token: String,
    ) -> Self {
        Self {
            revision,
            base_version,
            next_version,
            base_text,
            text,
            review_token,
            writes: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftPublishResult {
    pub workflow_id: String,
    pub version: String,
    pub apply: ConfigApplyResult,
}

/// Where a new workflow's file goes (#1373): the folder of the first configured `workflows`
/// pattern that takes a new `.yaml` file, or `workflows` when none does - in which case
/// `pattern` is what to add to the configuration so a publish there is registered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowCreateTarget {
    /// The folder, relative to the configuration directory, `/`-separated.
    pub folder: String,
    pub covered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

impl WorkflowCreateTarget {
    /// The fields without a default. The others have theirs.
    pub fn new(folder: String, covered: bool) -> Self {
        Self {
            folder,
            covered,
            pattern: None,
        }
    }
}

/// One prompt template a starter brings (#1377): its id, which is also its path under the
/// templates folder, and its file's bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StarterTemplate {
    pub id: String,
    pub text: String,
}

/// The sources a coordinator's `create_workflow_draft` takes too: every one but a run (2.182).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorCreateSource {
    Blank(CoordinatorCreateSourceBlank),
    Workflow(CoordinatorCreateSourceWorkflow),
    Starter(CoordinatorCreateSourceStarter),
}

impl<'de> Deserialize<'de> for CoordinatorCreateSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("blank") => types::read(value).map(Self::Blank),
            Some("workflow") => types::read(value).map(Self::Workflow),
            Some("starter") => types::read(value).map(Self::Starter),
            _ => Err(types::unknown_tag("CoordinatorCreateSource", "kind", &value)),
        }
    }
}

impl CoordinatorCreateSource {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Blank(_) => "blank",
            Self::Workflow(_) => "workflow",
            Self::Starter(_) => "starter",
        }
    }
}

impl From<CoordinatorCreateSourceBlank> for CoordinatorCreateSource {
    fn from(value: CoordinatorCreateSourceBlank) -> Self {
        Self::Blank(value)
    }
}

impl From<CoordinatorCreateSourceWorkflow> for CoordinatorCreateSource {
    fn from(value: CoordinatorCreateSourceWorkflow) -> Self {
        Self::Workflow(value)
    }
}

impl From<CoordinatorCreateSourceStarter> for CoordinatorCreateSource {
    fn from(value: CoordinatorCreateSourceStarter) -> Self {
        Self::Starter(value)
    }
}

/// Where a new workflow starts from: a blank graph, a copy of a registered workflow,
/// (protocol 2.31, #1377) one of the app's standard starters, sent whole with the templates it
/// uses, so a daemon that does not ship them still creates it, or (protocol 2.182, #2446) the
/// graph a one-off run recorded, which has no workflow file to copy. `runId` names that run; any
/// other run is refused, since its workflow is one `workflow` can copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum WorkflowCreateSource {
    Blank(CoordinatorCreateSourceBlank),
    Workflow(CoordinatorCreateSourceWorkflow),
    Starter(CoordinatorCreateSourceStarter),
    Run(WorkflowCreateSourceRun),
}

impl<'de> Deserialize<'de> for WorkflowCreateSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("blank") => types::read(value).map(Self::Blank),
            Some("workflow") => types::read(value).map(Self::Workflow),
            Some("starter") => types::read(value).map(Self::Starter),
            Some("run") => types::read(value).map(Self::Run),
            _ => Err(types::unknown_tag("WorkflowCreateSource", "kind", &value)),
        }
    }
}

impl WorkflowCreateSource {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Blank(_) => "blank",
            Self::Workflow(_) => "workflow",
            Self::Starter(_) => "starter",
            Self::Run(_) => "run",
        }
    }
}

impl From<CoordinatorCreateSourceBlank> for WorkflowCreateSource {
    fn from(value: CoordinatorCreateSourceBlank) -> Self {
        Self::Blank(value)
    }
}

impl From<CoordinatorCreateSourceWorkflow> for WorkflowCreateSource {
    fn from(value: CoordinatorCreateSourceWorkflow) -> Self {
        Self::Workflow(value)
    }
}

impl From<CoordinatorCreateSourceStarter> for WorkflowCreateSource {
    fn from(value: CoordinatorCreateSourceStarter) -> Self {
        Self::Starter(value)
    }
}

impl From<WorkflowCreateSourceRun> for WorkflowCreateSource {
    fn from(value: WorkflowCreateSourceRun) -> Self {
        Self::Run(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftCreateParams {
    pub workflow_id: String,
    pub name: String,
    /// Absent is blank.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<WorkflowCreateSource>,
}

impl WorkflowDraftCreateParams {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String, name: String) -> Self {
        Self {
            workflow_id,
            name,
            from: None,
        }
    }
}

/// One never-published draft, for the Workflows list's "Draft, not published" row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewWorkflowDraftSummary {
    pub workflow_id: String,
    pub name: String,
    pub path: String,
    pub covered: bool,
    pub owner: NewWorkflowDraftSummaryOwner,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDraftListNewResult {
    /// Absent when new workflows cannot be created here (a managed release).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<WorkflowCreateTarget>,
    /// Why creating is refused here, in a sentence, when `target` is absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub drafts: Vec<NewWorkflowDraftSummary>,
    /// The kinds of `from` this daemon's `create` takes (protocol 2.182, #2446). Absent on a daemon from
    /// before it, which takes no `run`. Plain strings, so a later kind does not fail an older client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<String>>,
}

impl WorkflowDraftListNewResult {
    /// The fields without a default. The others have theirs.
    pub fn new(drafts: Vec<NewWorkflowDraftSummary>) -> Self {
        Self {
            target: None,
            reason: None,
            drafts,
            sources: None,
        }
    }
}

/// Protocol 2.39 (#1378): delete a published workflow's file. `validateOnly` is the review:
/// what refers to the workflow and the source revision a delete must name. A delete is refused
/// while anything refers to it, while a configured workflow cannot be parsed to check, or while
/// any unpublished draft of it exists; past runs keep reading the definition their store recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDeleteParams {
    pub workflow_id: String,
    /// sha256 of the file as reviewed; required unless `validateOnly`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_source_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_only: Option<bool>,
}

impl WorkflowDeleteParams {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String) -> Self {
        Self {
            workflow_id,
            expected_source_revision: None,
            validate_only: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDeleteResult {
    pub deleted: bool,
    /// Relative to the configuration directory, `/`-separated.
    pub path: String,
    /// sha256 of the file this review read.
    pub source_revision: String,
    /// What refers to the workflow: `setting:program.workflow`, `setting:program.itemWorkflow`,
    /// and `workflow:\<id>:\<node>` for a step in another workflow that runs it. A delete is
    /// refused while any remain.
    pub used_by: Vec<String>,
    /// What could not be checked for uses: configured workflow files that do not parse, and
    /// `workflow:\<id>:\<node>` for a step that chooses its workflow at run time
    /// (`forEach.workflow`), so may run this one. A delete is refused while any remain.
    pub unchecked: Vec<String>,
    /// Unpublished drafts of this workflow, anyone's; a delete is refused while any exist.
    pub drafts: i64,
    /// The generation activated without the workflow; present once deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply: Option<ConfigApplyResult>,
}

impl WorkflowDeleteResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        deleted: bool,
        path: String,
        source_revision: String,
        used_by: Vec<String>,
        unchecked: Vec<String>,
        drafts: i64,
    ) -> Self {
        Self {
            deleted,
            path,
            source_revision,
            used_by,
            unchecked,
            drafts,
            apply: None,
        }
    }
}

/// Protocol 2.40 (#1378): rename a published workflow's id, updating every reference in the
/// same reviewed change: the program settings, and each step in another workflow that runs it
/// by name. `validateOnly` is the review and returns the `reviewToken` the rename must name,
/// which binds the workflow file, every file it updates and the configuration. Refused while a
/// reference cannot be checked or updated, while any unpublished draft of it exists, or while
/// the new id is taken. Past runs keep the old id and read the definition their store recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRenameParams {
    pub workflow_id: String,
    pub new_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_only: Option<bool>,
}

impl WorkflowRenameParams {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String, new_id: String) -> Self {
        Self {
            workflow_id,
            new_id,
            review_token: None,
            validate_only: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRenameResult {
    pub renamed: bool,
    /// The file now, and where the renamed workflow goes; both relative, `/`-separated.
    pub path: String,
    pub new_path: String,
    /// The references the rename rewrites, in the same shapes as a delete's `usedBy`:
    /// `setting:program.workflow`, `setting:program.itemWorkflow`, `workflow:\<id>:\<node>`. Each
    /// workflow it rewrites is published at its next version.
    pub updates: Vec<String>,
    /// As a delete's: unparseable workflow files and run-time `forEach.workflow` choices.
    pub unchecked: Vec<String>,
    pub drafts: i64,
    /// Binds the rename to this review: every file it reads or writes, and the configuration.
    pub review_token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply: Option<ConfigApplyResult>,
}

impl WorkflowRenameResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        renamed: bool,
        path: String,
        new_path: String,
        updates: Vec<String>,
        unchecked: Vec<String>,
        drafts: i64,
        review_token: String,
    ) -> Self {
        Self {
            renamed,
            path,
            new_path,
            updates,
            unchecked,
            drafts,
            review_token,
            apply: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftMethodWorkflowDraftsApplyParams {
    pub workflow_id: String,
    pub expected_revision: i64,
    pub ops: Vec<DraftOperation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftMethodWorkflowDraftsPublishParams {
    pub workflow_id: String,
    pub expected_revision: i64,
    pub review_token: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct WorkflowDraftMethodWorkflowDraftsDiscardResult {}

impl Serialize for WorkflowDraftMethodWorkflowDraftsDiscardResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("discarded", &true)?;
        map.end()
    }
}

impl WorkflowDraftMethodWorkflowDraftsDiscardResult {
    pub const DISCARDED: bool = true;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDraftMethodWorkflowDraftsListNewParams {}

/// Root when empty or absent. Bounded: nothing in a real workflow nests deeper.
pub type DraftGraphPath = Vec<DraftGraphStep>;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationAddNode {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
    pub node: IndexMap<String, Value>,
}

impl Serialize for DraftOperationAddNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "addNode")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("node", &self.node)?;
        map.end()
    }
}

impl DraftOperationAddNode {
    pub const OP: &'static str = "addNode";
}

impl DraftOperationAddNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, node: IndexMap<String, Value>) -> Self {
        Self { graph: None, id, node }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationInsertNode {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
    pub node: IndexMap<String, Value>,
    pub edge: i64,
}

impl Serialize for DraftOperationInsertNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "insertNode")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("node", &self.node)?;
        map.serialize_entry("edge", &self.edge)?;
        map.end()
    }
}

impl DraftOperationInsertNode {
    pub const OP: &'static str = "insertNode";
}

impl DraftOperationInsertNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, node: IndexMap<String, Value>, edge: i64) -> Self {
        Self {
            graph: None,
            id,
            node,
            edge,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationUpdateNode {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
    pub set: Option<IndexMap<String, Value>>,
    pub unset: Option<Vec<String>>,
}

impl Serialize for DraftOperationUpdateNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "updateNode")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.set {
            map.serialize_entry("set", value)?;
        }
        if let Some(value) = &self.unset {
            map.serialize_entry("unset", value)?;
        }
        map.end()
    }
}

impl DraftOperationUpdateNode {
    pub const OP: &'static str = "updateNode";
}

impl DraftOperationUpdateNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            graph: None,
            id,
            set: None,
            unset: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationRenameNode {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
    pub to: String,
}

impl Serialize for DraftOperationRenameNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "renameNode")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("to", &self.to)?;
        map.end()
    }
}

impl DraftOperationRenameNode {
    pub const OP: &'static str = "renameNode";
}

impl DraftOperationRenameNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, to: String) -> Self {
        Self { graph: None, id, to }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationChangeType {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
    pub r#type: String,
}

impl Serialize for DraftOperationChangeType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "changeType")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("type", &self.r#type)?;
        map.end()
    }
}

impl DraftOperationChangeType {
    pub const OP: &'static str = "changeType";
}

impl DraftOperationChangeType {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, r#type: String) -> Self {
        Self {
            graph: None,
            id,
            r#type,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationRemoveNode {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
    pub detach: Option<bool>,
}

impl Serialize for DraftOperationRemoveNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "removeNode")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.detach {
            map.serialize_entry("detach", value)?;
        }
        map.end()
    }
}

impl DraftOperationRemoveNode {
    pub const OP: &'static str = "removeNode";
}

impl DraftOperationRemoveNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            graph: None,
            id,
            detach: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationMoveNode {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
    pub before: Option<String>,
}

impl Serialize for DraftOperationMoveNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "moveNode")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.before {
            map.serialize_entry("before", value)?;
        }
        map.end()
    }
}

impl DraftOperationMoveNode {
    pub const OP: &'static str = "moveNode";
}

impl DraftOperationMoveNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            graph: None,
            id,
            before: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationAddEdge {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub from: String,
    pub to: String,
    pub when: Option<String>,
    pub label: Option<String>,
}

impl Serialize for DraftOperationAddEdge {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "addEdge")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("from", &self.from)?;
        map.serialize_entry("to", &self.to)?;
        if let Some(value) = &self.when {
            map.serialize_entry("when", value)?;
        }
        if let Some(value) = &self.label {
            map.serialize_entry("label", value)?;
        }
        map.end()
    }
}

impl DraftOperationAddEdge {
    pub const OP: &'static str = "addEdge";
}

impl DraftOperationAddEdge {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String, to: String) -> Self {
        Self {
            graph: None,
            from,
            to,
            when: None,
            label: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationUpdateEdge {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub index: i64,
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default, deserialize_with = "orrery_js::double_option::deserialize")]
    pub when: Option<Option<String>>,
    #[serde(default, deserialize_with = "orrery_js::double_option::deserialize")]
    pub label: Option<Option<String>>,
}

impl Serialize for DraftOperationUpdateEdge {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "updateEdge")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("index", &self.index)?;
        if let Some(value) = &self.from {
            map.serialize_entry("from", value)?;
        }
        if let Some(value) = &self.to {
            map.serialize_entry("to", value)?;
        }
        if let Some(value) = &self.when {
            map.serialize_entry("when", value)?;
        }
        if let Some(value) = &self.label {
            map.serialize_entry("label", value)?;
        }
        map.end()
    }
}

impl DraftOperationUpdateEdge {
    pub const OP: &'static str = "updateEdge";
}

impl DraftOperationUpdateEdge {
    /// The fields without a default. The others have theirs.
    pub fn new(index: i64) -> Self {
        Self {
            graph: None,
            index,
            from: None,
            to: None,
            when: None,
            label: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationRemoveEdge {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub index: i64,
}

impl Serialize for DraftOperationRemoveEdge {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "removeEdge")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("index", &self.index)?;
        map.end()
    }
}

impl DraftOperationRemoveEdge {
    pub const OP: &'static str = "removeEdge";
}

impl DraftOperationRemoveEdge {
    /// The fields without a default. The others have theirs.
    pub fn new(index: i64) -> Self {
        Self { graph: None, index }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationSetStart {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
}

impl Serialize for DraftOperationSetStart {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "setStart")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        map.end()
    }
}

impl DraftOperationSetStart {
    pub const OP: &'static str = "setStart";
}

impl DraftOperationSetStart {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self { graph: None, id }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftOperationSetWorkflow {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "orrery_js::double_option::deserialize")]
    pub description: Option<Option<String>>,
    #[serde(default, deserialize_with = "orrery_js::double_option::deserialize")]
    pub capabilities: Option<Option<DraftCapabilityScope>>,
    #[serde(default, deserialize_with = "orrery_js::double_option::deserialize")]
    pub vars: Option<Option<IndexMap<String, Value>>>,
    #[serde(default, deserialize_with = "orrery_js::double_option::deserialize")]
    pub inputs: Option<Option<IndexMap<String, String>>>,
    #[serde(default, deserialize_with = "orrery_js::double_option::deserialize")]
    pub input_schema: Option<Option<DraftOperationSetWorkflowInputSchema>>,
}

impl Serialize for DraftOperationSetWorkflow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "setWorkflow")?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.capabilities {
            map.serialize_entry("capabilities", value)?;
        }
        if let Some(value) = &self.vars {
            map.serialize_entry("vars", value)?;
        }
        if let Some(value) = &self.inputs {
            map.serialize_entry("inputs", value)?;
        }
        if let Some(value) = &self.input_schema {
            map.serialize_entry("inputSchema", value)?;
        }
        map.end()
    }
}

impl DraftOperationSetWorkflow {
    pub const OP: &'static str = "setWorkflow";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftOperationSetWorkflowInputSchema {
    pub fields: IndexMap<String, IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown: Option<String>,
    /// The keys the schema does not name.
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl DraftOperationSetWorkflowInputSchema {
    /// The fields without a default. The others have theirs.
    pub fn new(fields: IndexMap<String, IndexMap<String, Value>>) -> Self {
        Self {
            fields,
            unknown: None,
            extra: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct DraftOperationPlace {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
    pub x: f64,
    pub y: f64,
}

impl Serialize for DraftOperationPlace {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "place")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("x", &self.x)?;
        map.serialize_entry("y", &self.y)?;
        map.end()
    }
}

impl DraftOperationPlace {
    pub const OP: &'static str = "place";
}

impl DraftOperationPlace {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, x: f64, y: f64) -> Self {
        Self { graph: None, id, x, y }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DraftOperationUnpin {
    pub graph: Option<Vec<DraftGraphStep>>,
    pub id: String,
}

impl Serialize for DraftOperationUnpin {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "unpin")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.serialize_entry("id", &self.id)?;
        map.end()
    }
}

impl DraftOperationUnpin {
    pub const OP: &'static str = "unpin";
}

impl DraftOperationUnpin {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self { graph: None, id }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DraftOperationTidy {
    pub graph: Option<Vec<DraftGraphStep>>,
}

impl Serialize for DraftOperationTidy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("op", "tidy")?;
        if let Some(value) = &self.graph {
            map.serialize_entry("graph", value)?;
        }
        map.end()
    }
}

impl DraftOperationTidy {
    pub const OP: &'static str = "tidy";
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DraftLayoutGraphs {
    pub x: f64,
    pub y: f64,
}

orrery_schema::string_enum! {
    pub enum DraftIssueSeverity {
        Error = "error",
        Warning = "warning",
        Note = "note",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftViewOwner {
    pub principal_id: String,
    /// The caller made this draft. Anyone else sees it read-only.
    pub you: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDraftViewBase {
    pub version: String,
    /// sha256 of the workflow file the draft was taken from.
    pub revision: String,
    /// False once the file on disk no longer matches: the draft cannot publish over it.
    pub current: bool,
    pub text: String,
    /// The base, parsed but not schema-defaulted, so a diff compares like with like.
    pub document: Value,
}

/// Protocol 2.30 (#1373): present on a draft of a workflow that has never been published,
/// made by `workflowDrafts.create`. Its base is empty, and publish creates the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftViewCreated {
    /// Where publish will write the file, relative to the configuration directory.
    pub path: String,
    /// A configured `workflows` pattern matches the path, so a publish registers it.
    pub covered: bool,
    /// The pattern to add to `workflows` when it is not covered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Protocol 2.31 (#1377): a starter's templates. `kept` ones were already in the workspace
    /// and are left as they are; the rest are written beside the workflow when it publishes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub templates: Option<Vec<WorkflowDraftViewCreatedTemplates>>,
    /// The pattern to add to `templates` when a template to write is not covered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_pattern: Option<String>,
}

impl WorkflowDraftViewCreated {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String, covered: bool) -> Self {
        Self {
            path,
            covered,
            pattern: None,
            templates: None,
            template_pattern: None,
        }
    }
}

/// Protocol 2.31 (#1377): a starter's templates. `kept` ones were already in the workspace
/// and are left as they are; the rest are written beside the workflow when it publishes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDraftViewCreatedTemplates {
    pub id: String,
    pub path: String,
    pub kept: bool,
    pub covered: bool,
}

/// Every file publish writes besides the workflow's text (#1892): a starter's new templates, each
/// with exactly its bytes, and the layout sidecar as it is now and as publish writes it. Bound by
/// `reviewToken`. Absent from a daemon before #1892.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDraftReviewWrites {
    /// The workflow file, relative to the configuration directory, `/`-separated.
    pub path: String,
    /// A starter's templates publish creates (never one already there), with exactly their bytes.
    pub templates: Vec<WorkflowDraftReviewWritesTemplates>,
    /// The layout sidecar: its bytes now (`null`: no file) and exactly the bytes publish writes.
    pub layout: WorkflowDraftReviewWritesLayout,
}

/// A starter's templates publish creates (never one already there), with exactly their bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDraftReviewWritesTemplates {
    pub id: String,
    pub path: String,
    pub text: String,
}

/// The layout sidecar: its bytes now (`null`: no file) and exactly the bytes publish writes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDraftReviewWritesLayout {
    pub path: String,
    pub before: Option<String>,
    pub after: String,
}

impl WorkflowDraftReviewWritesLayout {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String, after: String) -> Self {
        Self {
            path,
            before: None,
            after,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CoordinatorCreateSourceBlank {}

impl Serialize for CoordinatorCreateSourceBlank {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "blank")?;
        map.end()
    }
}

impl CoordinatorCreateSourceBlank {
    pub const KIND: &'static str = "blank";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorCreateSourceWorkflow {
    pub workflow_id: String,
}

impl Serialize for CoordinatorCreateSourceWorkflow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "workflow")?;
        map.serialize_entry("workflowId", &self.workflow_id)?;
        map.end()
    }
}

impl CoordinatorCreateSourceWorkflow {
    pub const KIND: &'static str = "workflow";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorCreateSourceStarter {
    pub starter_id: String,
    pub text: String,
    pub templates: Vec<StarterTemplate>,
}

impl Serialize for CoordinatorCreateSourceStarter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "starter")?;
        map.serialize_entry("starterId", &self.starter_id)?;
        map.serialize_entry("text", &self.text)?;
        map.serialize_entry("templates", &self.templates)?;
        map.end()
    }
}

impl CoordinatorCreateSourceStarter {
    pub const KIND: &'static str = "starter";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowCreateSourceRun {
    pub run_id: String,
}

impl Serialize for WorkflowCreateSourceRun {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "run")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.end()
    }
}

impl WorkflowCreateSourceRun {
    pub const KIND: &'static str = "run";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewWorkflowDraftSummaryOwner {
    pub principal_id: String,
    pub you: bool,
}

/// `workflowId`
pub static WORKFLOW_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2384);
/// `nodeId`
pub static NODE_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2385);
/// `revision`
pub static REVISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2386);
/// `DraftGraphStepSchema`
pub static DRAFT_GRAPH_STEP_SCHEMA: Schema = Schema::at(&super::GRAPH, 2388);
/// `DraftGraphPathSchema`
pub static DRAFT_GRAPH_PATH_SCHEMA: Schema = Schema::at(&super::GRAPH, 2389);
/// `NodeBodySchema`
pub static NODE_BODY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2390);
/// `graph`
pub static GRAPH_SCHEMA: Schema = Schema::at(&super::GRAPH, 2391);
/// `edgeIndex`
pub static EDGE_INDEX_SCHEMA: Schema = Schema::at(&super::GRAPH, 2392);
/// `expression`
pub static EXPRESSION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2393);
/// `coordinate`
pub static COORDINATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2394);
/// `draftCapabilityId`
pub static DRAFT_CAPABILITY_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2395);
/// `draftCapabilityIds`
pub static DRAFT_CAPABILITY_IDS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2396);
/// `DraftCapabilitySelectionSchema`
pub static DRAFT_CAPABILITY_SELECTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2398);
/// `DraftCapabilityScopeSchema`
pub static DRAFT_CAPABILITY_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2400);
/// `DraftOperationSchema`
pub static DRAFT_OPERATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2453);
/// `DraftLayoutSchema`
pub static DRAFT_LAYOUT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2457);
/// `DraftIssueSchema`
pub static DRAFT_ISSUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2459);
/// `WorkflowDraftViewSchema`
pub static WORKFLOW_DRAFT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2468);
/// `target`
pub static TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 2469);
/// `mutation`
pub static MUTATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2470);
/// `WorkflowDraftGetResultSchema`
pub static WORKFLOW_DRAFT_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2472);
/// `WorkflowDraftReviewSchema`
pub static WORKFLOW_DRAFT_REVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2478);
/// `WorkflowDraftPublishResultSchema`
pub static WORKFLOW_DRAFT_PUBLISH_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2479);
/// `WorkflowCreateTargetSchema`
pub static WORKFLOW_CREATE_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 2480);
/// `starterTemplateId`
pub static STARTER_TEMPLATE_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2481);
/// `StarterTemplateSchema`
pub static STARTER_TEMPLATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2483);
/// `CoordinatorCreateSourceSchema`
pub static COORDINATOR_CREATE_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2492);
/// `WorkflowCreateSourceSchema`
pub static WORKFLOW_CREATE_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2494);
/// `WorkflowDraftCreateParamsSchema`
pub static WORKFLOW_DRAFT_CREATE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2497);
/// `NewWorkflowDraftSummarySchema`
pub static NEW_WORKFLOW_DRAFT_SUMMARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2498);
/// `WorkflowDraftListNewResultSchema`
pub static WORKFLOW_DRAFT_LIST_NEW_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2501);
/// `WorkflowDeleteParamsSchema`
pub static WORKFLOW_DELETE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2504);
/// `WorkflowDeleteResultSchema`
pub static WORKFLOW_DELETE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2506);
/// `WorkflowRenameParamsSchema`
pub static WORKFLOW_RENAME_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2507);
/// `WorkflowRenameResultSchema`
pub static WORKFLOW_RENAME_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2508);
/// `WORKFLOW_DRAFT_METHOD_CONTRACTS`
pub static WORKFLOW_DRAFT_METHOD_CONTRACTS: SchemaTable = SchemaTable::new(&[
    ("workflowDrafts.get/params", &super::GRAPH, 2469),
    ("workflowDrafts.get/result", &super::GRAPH, 2472),
    ("workflowDrafts.open/params", &super::GRAPH, 2469),
    ("workflowDrafts.open/result", &super::GRAPH, 2468),
    ("workflowDrafts.apply/params", &super::GRAPH, 2510),
    ("workflowDrafts.apply/result", &super::GRAPH, 2468),
    ("workflowDrafts.undo/params", &super::GRAPH, 2470),
    ("workflowDrafts.undo/result", &super::GRAPH, 2468),
    ("workflowDrafts.redo/params", &super::GRAPH, 2470),
    ("workflowDrafts.redo/result", &super::GRAPH, 2468),
    ("workflowDrafts.review/params", &super::GRAPH, 2470),
    ("workflowDrafts.review/result", &super::GRAPH, 2478),
    ("workflowDrafts.publish/params", &super::GRAPH, 2511),
    ("workflowDrafts.publish/result", &super::GRAPH, 2479),
    ("workflowDrafts.discard/params", &super::GRAPH, 2470),
    ("workflowDrafts.discard/result", &super::GRAPH, 2512),
    ("workflowDrafts.create/params", &super::GRAPH, 2497),
    ("workflowDrafts.create/result", &super::GRAPH, 2468),
    ("workflowDrafts.listNew/params", &super::GRAPH, 2513),
    ("workflowDrafts.listNew/result", &super::GRAPH, 2501),
    ("workflowDrafts.dryRun/params", &super::GRAPH, 1683),
    ("workflowDrafts.dryRun/result", &super::GRAPH, 1685),
    ("workflowDrafts.deleteWorkflow/params", &super::GRAPH, 2504),
    ("workflowDrafts.deleteWorkflow/result", &super::GRAPH, 2506),
    ("workflowDrafts.renameWorkflow/params", &super::GRAPH, 2507),
    ("workflowDrafts.renameWorkflow/result", &super::GRAPH, 2508),
]);
orrery_schema::parsed!(DraftGraphStep, DRAFT_GRAPH_STEP_SCHEMA);
orrery_schema::parsed!(DraftCapabilitySelection, DRAFT_CAPABILITY_SELECTION_SCHEMA);
orrery_schema::parsed!(DraftCapabilityScope, DRAFT_CAPABILITY_SCOPE_SCHEMA);
orrery_schema::parsed!(DraftOperation, DRAFT_OPERATION_SCHEMA);
orrery_schema::parsed!(DraftLayout, DRAFT_LAYOUT_SCHEMA);
orrery_schema::parsed!(DraftIssue, DRAFT_ISSUE_SCHEMA);
orrery_schema::parsed!(WorkflowDraftView, WORKFLOW_DRAFT_VIEW_SCHEMA);
orrery_schema::parsed!(Target, TARGET_SCHEMA);
orrery_schema::parsed!(Mutation, MUTATION_SCHEMA);
orrery_schema::parsed!(WorkflowDraftGetResult, WORKFLOW_DRAFT_GET_RESULT_SCHEMA);
orrery_schema::parsed!(WorkflowDraftReview, WORKFLOW_DRAFT_REVIEW_SCHEMA);
orrery_schema::parsed!(WorkflowDraftPublishResult, WORKFLOW_DRAFT_PUBLISH_RESULT_SCHEMA);
orrery_schema::parsed!(WorkflowCreateTarget, WORKFLOW_CREATE_TARGET_SCHEMA);
orrery_schema::parsed!(StarterTemplate, STARTER_TEMPLATE_SCHEMA);
orrery_schema::parsed!(CoordinatorCreateSource, COORDINATOR_CREATE_SOURCE_SCHEMA);
orrery_schema::parsed!(WorkflowCreateSource, WORKFLOW_CREATE_SOURCE_SCHEMA);
orrery_schema::parsed!(WorkflowDraftCreateParams, WORKFLOW_DRAFT_CREATE_PARAMS_SCHEMA);
orrery_schema::parsed!(NewWorkflowDraftSummary, NEW_WORKFLOW_DRAFT_SUMMARY_SCHEMA);
orrery_schema::parsed!(WorkflowDraftListNewResult, WORKFLOW_DRAFT_LIST_NEW_RESULT_SCHEMA);
orrery_schema::parsed!(WorkflowDeleteParams, WORKFLOW_DELETE_PARAMS_SCHEMA);
orrery_schema::parsed!(WorkflowDeleteResult, WORKFLOW_DELETE_RESULT_SCHEMA);
orrery_schema::parsed!(WorkflowRenameParams, WORKFLOW_RENAME_PARAMS_SCHEMA);
orrery_schema::parsed!(WorkflowRenameResult, WORKFLOW_RENAME_RESULT_SCHEMA);
