//! Generated from packages/protocol/src/operator-tools.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use super::operator_reads::OperatorTarget;
use super::runs::RunSummaryView;
use super::workflow_drafts::{
    DraftIssue, DraftLayout, DraftOperation, WorkflowCreateSource, WorkflowDraftViewCreated, WorkflowDraftViewOwner,
};
use orrery_model::generated::model_run::{DryRunFixtures, DryRunReport};
use orrery_model::generated::peers_envelope::{PeerMessageKind, PeerPriority};

/// One operator command as JSON, in bytes: the most a tool surface takes for a call.
pub const OPERATOR_COMMAND_BYTES: i64 = 65_536;

/// Room beside the spec in a command that carries one (#1975): the view id, the revision, a
/// change note of 500 characters, fifty feedback ids, and the envelope the adapter adds. Far
/// more than those come to, so the validator's limit is the one a spec meets.
pub const UI_SPEC_COMMAND_ROOM_BYTES: i64 = 8_192;

/// What calling a tool does. `read` changes nothing; `message` puts words in front of an agent;
/// `mutate` changes durable state; `run` admits or continues work that spends agent time. MCP's
/// annotations derive from it: only `read` is read-only, idempotent and non-destructive.
pub const OPERATOR_TOOL_EFFECTS: &[&str] = &["read", "message", "mutate", "run"];

/// Whether a person is asked before a coordinator calls the tool: `auto` (never asked), `ask` (asked
/// unless a mandate covers it) or `ask-always` (asked on every call; a mandate never covers it).
/// Every read is `auto`; every other tool names its own. The action gate (#1885) asks a person for
/// every call that is not `auto`; with no mandates yet, `ask` and `ask-always` are asked alike.
pub const OPERATOR_TOOL_APPROVALS: &[&str] = &["auto", "ask", "ask-always"];

/// Who may be offered the tool: `all` (every surface, the MCP operator adapter included), or only
/// the daemon's `coordinator` agent, or only an `agent-peer` in a collaboration scope. `resume_run`
/// (#1893), the workflow draft tools (#1891), `publish_workflow_draft` (#1892) and the principal
/// participant's peer tools (#1890) are `coordinator` tools; `agent-peer` is reserved.
/// Only `all` tools are published over MCP.
pub const OPERATOR_TOOL_AUDIENCES: &[&str] = &["all", "coordinator", "agent-peer"];

/// The incubating flags (`packages/core/src/features.ts`) a tool can depend on. A host that
/// publishes tools asks whether each is on in its own process, through `operatorToolsWith`.
pub const OPERATOR_TOOL_FLAGS: &[&str] = &["coordinator"];

/// How a workflow draft tool's approval works (#1891): one approval per draft. A `grants` tool
/// (create, open) is asked like any action, and once its call has made the person's own draft, that
/// approval covers the draft: the `grants` tools and the `covered` tools (edit, review, dry run) on
/// the same draft, in the same coordinator thread, run as the person without asking again, while
/// that draft is still the one the approval made or opened. A `covered` tool is never asked for on
/// its own: without such an approval it is refused. Publishing is neither (#1892): it is an
/// `ask-always` action of its own, whose card shows the reviewed diff, that no draft approval covers.
pub const OPERATOR_TOOL_DRAFT_APPROVALS: &[&str] = &["grants", "covered"];

/// The `ui.*` methods whose presence in a caller's discovery means the caller holds the person's
/// own authority over views (`ui.manage`), not a proposer's (#1973; ADR 0016, "Authority").
///
/// A tool surface never proposes with that authority. The daemon decides who wrote a revision
/// from the credential a call came through, and a save on a credential that holds `ui.manage` is
/// the person's own: there is no request field by which a tool could say "this one was an
/// agent's", and none it could be trusted to set. So a host offers `propose_ui_view` only to a
/// caller that may call `ui.views.save` and none of these (`uiProposalOffered`), and a proposal
/// is always recorded as an agent's because the daemon can see it is.
pub const UI_OWNER_ONLY_METHODS: &[&str] = &[
    "ui.views.activate",
    "ui.views.pin",
    "ui.views.unpin",
    "ui.views.rename",
    "ui.views.delete",
    "ui.feedback.add",
    "ui.feedback.resolve",
];

/// The `ui.*` methods no tool calls, on purpose (#1973): a person's own choices about a view,
/// writing or resolving a person's comment, and the data a view shows. Reading the comments is a
/// tool (`get_ui_feedback`, #1974), so a revision can address them. A test holds the registry to
/// this list.
pub const UI_METHODS_WITHOUT_A_TOOL: &[&str] = &[
    "ui.views.activate",
    "ui.views.pin",
    "ui.views.unpin",
    "ui.views.rename",
    "ui.views.delete",
    "ui.feedback.add",
    "ui.feedback.resolve",
    "ui.data.query",
];

/// A workflow draft as a coordinator tool answers it (#1891): the editor's view without the two
/// parsed copies of the YAML (`document`, `base.document`), which repeat `text` and `base.text`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorDraftView {
    pub workflow_id: String,
    pub owner: WorkflowDraftViewOwner,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    /// The draft's YAML, comments and all.
    pub text: String,
    /// The published layout, so the viewer and a new draft draw the same arrangement.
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
    pub base: CoordinatorDraftViewBase,
}

impl CoordinatorDraftView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workflow_id: String,
        owner: WorkflowDraftViewOwner,
        revision: i64,
        created_at: String,
        updated_at: String,
        text: String,
        layout: DraftLayout,
        issues: Vec<DraftIssue>,
        dirty: bool,
        can_undo: bool,
        can_redo: bool,
        base: CoordinatorDraftViewBase,
    ) -> Self {
        Self {
            workflow_id,
            owner,
            revision,
            created_at,
            updated_at,
            text,
            layout,
            issues,
            dirty,
            can_undo,
            can_redo,
            publish_blocked: None,
            custom_node_types: None,
            created: None,
            base,
        }
    }
}

/// A dry run as a coordinator tool answers it (#1891): the root row and the report. The rendered
/// prompts (`simulatedPrompts`) are for the person's own screen and are left out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorDraftDryRunResult {
    pub run_id: String,
    /// The root's row, marked `dryRun`.
    pub run: RunSummaryView,
    pub report: DryRunReport,
    pub as_of: String,
}

/// A page tool's arguments from before 2.84: the page params without the collection, which the
/// tool fixes, and without the 2.84 filters, which only the tools that use them take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub limit: i64,
}

impl PageInput {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget) -> Self {
        Self {
            target,
            run_id: None,
            workflow_id: None,
            workflow_version: None,
            step_run_id: None,
            request_id: None,
            cursor: None,
            limit: 50,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorOperationsDiscoverInput {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorOperationsDaemonsInput {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsWorkflowDraftInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub workflow_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsDryRunReportInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsCreateWorkflowDraftInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub workflow_id: String,
    pub name: String,
    /// Absent is blank.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<WorkflowCreateSource>,
}

impl OperatorOperationsCreateWorkflowDraftInput {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, workflow_id: String, name: String) -> Self {
        Self {
            target,
            workflow_id,
            name,
            from: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsEditWorkflowDraftInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub workflow_id: String,
    pub expected_revision: i64,
    pub ops: Vec<DraftOperation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsReviewWorkflowDraftInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub workflow_id: String,
    pub expected_revision: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsDryRunWorkflowDraftInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub workflow_id: String,
    /// The draft revision to simulate; a later edit is `CONFIG_STALE`, as for every draft write.
    pub expected_revision: i64,
    /// Launch inputs, validated as a live launch validates them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixtures: Option<DryRunFixtures>,
    /// Most steps across the whole tree; 500 when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<i64>,
}

impl OperatorOperationsDryRunWorkflowDraftInput {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, workflow_id: String, expected_revision: i64) -> Self {
        Self {
            target,
            workflow_id,
            expected_revision,
            vars: None,
            fixtures: None,
            max_steps: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsPublishWorkflowDraftInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub workflow_id: String,
    pub expected_revision: i64,
    pub review_token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsResumeInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsPeersJoinInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
    pub groups: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsPeersSendInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
    pub to: Vec<String>,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<PeerMessageKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<PeerPriority>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

impl OperatorOperationsPeersSendInput {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, run_id: String, to: Vec<String>, body: String) -> Self {
        Self {
            target,
            run_id,
            to,
            body,
            kind: None,
            priority: None,
            in_reply_to: None,
            thread_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsPeersInboxInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_messages: Option<i64>,
}

impl OperatorOperationsPeersInboxInput {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, run_id: String) -> Self {
        Self {
            target,
            run_id,
            max_messages: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorOperationsPeersAckInput {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
    pub message_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorDraftViewBase {
    pub version: String,
    /// sha256 of the workflow file the draft was taken from.
    pub revision: String,
    /// False once the file on disk no longer matches: the draft cannot publish over it.
    pub current: bool,
    pub text: String,
}

/// `CoordinatorDraftViewSchema`
pub static COORDINATOR_DRAFT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2379);
/// `CoordinatorDraftDryRunResultSchema`
pub static COORDINATOR_DRAFT_DRY_RUN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2380);
/// `PAGE_INPUT`
pub static PAGE_INPUT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2398);
/// `OPERATOR_OPERATIONS`
pub static OPERATOR_OPERATIONS: SchemaTable = SchemaTable::new(&[
    ("hostResources/input", &super::GRAPH, 2219),
    ("hostResources/output", &super::GRAPH, 2220),
    ("discover/input", &super::GRAPH, 2381),
    ("discover/output", &super::GRAPH, 642),
    ("page/input", &super::GRAPH, 651),
    ("page/output", &super::GRAPH, 2218),
    ("config/input", &super::GRAPH, 2382),
    ("config/output", &super::GRAPH, 672),
    ("preflight/input", &super::GRAPH, 677),
    ("preflight/output", &super::GRAPH, 693),
    ("artifact/input", &super::GRAPH, 696),
    ("artifact/output", &super::GRAPH, 699),
    ("submitRequest/input", &super::GRAPH, 757),
    ("submitRequest/output", &super::GRAPH, 759),
    ("admitRun/input", &super::GRAPH, 760),
    ("admitRun/output", &super::GRAPH, 762),
    ("admission/input", &super::GRAPH, 751),
    ("admission/output", &super::GRAPH, 756),
    ("reconcileAdmission/input", &super::GRAPH, 751),
    ("reconcileAdmission/output", &super::GRAPH, 756),
    ("cancel/input", &super::GRAPH, 764),
    ("cancel/output", &super::GRAPH, 744),
    ("answer/input", &super::GRAPH, 765),
    ("answer/output", &super::GRAPH, 744),
    ("commandStatus/input", &super::GRAPH, 746),
    ("commandStatus/output", &super::GRAPH, 750),
    ("continueRun/input", &super::GRAPH, 766),
    ("continueRun/output", &super::GRAPH, 717),
    ("continuation/input", &super::GRAPH, 752),
    ("continuation/output", &super::GRAPH, 714),
    ("reconcileContinuation/input", &super::GRAPH, 752),
    ("reconcileContinuation/output", &super::GRAPH, 714),
    ("revise/input", &super::GRAPH, 767),
    ("revise/output", &super::GRAPH, 276),
    ("daemons/input", &super::GRAPH, 2383),
    ("daemons/output", &super::GRAPH, 2224),
    ("workflowDraft/input", &super::GRAPH, 2384),
    ("workflowDraft/output", &super::GRAPH, 2326),
    ("dryRunReport/input", &super::GRAPH, 2385),
    ("dryRunReport/output", &super::GRAPH, 1666),
    ("createWorkflowDraft/input", &super::GRAPH, 2386),
    ("createWorkflowDraft/output", &super::GRAPH, 2379),
    ("openWorkflowDraft/input", &super::GRAPH, 2387),
    ("openWorkflowDraft/output", &super::GRAPH, 2379),
    ("editWorkflowDraft/input", &super::GRAPH, 2388),
    ("editWorkflowDraft/output", &super::GRAPH, 2379),
    ("reviewWorkflowDraft/input", &super::GRAPH, 2389),
    ("reviewWorkflowDraft/output", &super::GRAPH, 2332),
    ("dryRunWorkflowDraft/input", &super::GRAPH, 2390),
    ("dryRunWorkflowDraft/output", &super::GRAPH, 2380),
    ("discardWorkflowDraft/input", &super::GRAPH, 2391),
    ("discardWorkflowDraft/output", &super::GRAPH, 2364),
    ("publishWorkflowDraft/input", &super::GRAPH, 2392),
    ("publishWorkflowDraft/output", &super::GRAPH, 2333),
    ("liveSession/input", &super::GRAPH, 2369),
    ("liveSession/output", &super::GRAPH, 2371),
    ("controlSession/input", &super::GRAPH, 2375),
    ("controlSession/output", &super::GRAPH, 2377),
    ("resume/input", &super::GRAPH, 2393),
    ("resume/output", &super::GRAPH, 132),
    ("peersJoin/input", &super::GRAPH, 2394),
    ("peersJoin/output", &super::GRAPH, 1194),
    ("peersSend/input", &super::GRAPH, 2395),
    ("peersSend/output", &super::GRAPH, 1177),
    ("peersInbox/input", &super::GRAPH, 2396),
    ("peersInbox/output", &super::GRAPH, 1198),
    ("peersAck/input", &super::GRAPH, 2397),
    ("peersAck/output", &super::GRAPH, 1202),
    ("uiCatalog/input", &super::GRAPH, 1464),
    ("uiCatalog/output", &super::GRAPH, 1478),
    ("uiValidate/input", &super::GRAPH, 1479),
    ("uiValidate/output", &super::GRAPH, 1484),
    ("uiViews/input", &super::GRAPH, 1497),
    ("uiViews/output", &super::GRAPH, 1500),
    ("uiView/input", &super::GRAPH, 1502),
    ("uiView/output", &super::GRAPH, 1506),
    ("uiPropose/input", &super::GRAPH, 1514),
    ("uiPropose/output", &super::GRAPH, 1515),
    ("uiFeedback/input", &super::GRAPH, 1526),
    ("uiFeedback/output", &super::GRAPH, 1528),
]);
orrery_schema::parsed!(CoordinatorDraftView, COORDINATOR_DRAFT_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorDraftDryRunResult, COORDINATOR_DRAFT_DRY_RUN_RESULT_SCHEMA);
orrery_schema::parsed!(PageInput, PAGE_INPUT_SCHEMA);
