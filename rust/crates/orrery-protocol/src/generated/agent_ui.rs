//! Generated from packages/protocol/src/agent-ui.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::agent_ui_spec::UiSpecIssueRead;
use super::version::ProtocolVersion;
use orrery_model::generated::model_ui_view::{UiViewAuthor, UiViewStatus};

pub const UI_CATALOG_METHOD: &str = "ui.catalog";

pub const UI_VIEWS_VALIDATE_METHOD: &str = "ui.views.validate";

pub const UI_VIEWS_LIST_METHOD: &str = "ui.views.list";

pub const UI_VIEWS_GET_METHOD: &str = "ui.views.get";

pub const UI_VIEWS_SAVE_METHOD: &str = "ui.views.save";

pub const UI_VIEWS_ACTIVATE_METHOD: &str = "ui.views.activate";

pub const UI_VIEWS_PIN_METHOD: &str = "ui.views.pin";

pub const UI_VIEWS_UNPIN_METHOD: &str = "ui.views.unpin";

pub const UI_VIEWS_RENAME_METHOD: &str = "ui.views.rename";

pub const UI_VIEWS_DELETE_METHOD: &str = "ui.views.delete";

pub const UI_FEEDBACK_LIST_METHOD: &str = "ui.feedback.list";

pub const UI_FEEDBACK_ADD_METHOD: &str = "ui.feedback.add";

pub const UI_FEEDBACK_RESOLVE_METHOD: &str = "ui.feedback.resolve";

/// The methods that read nothing a person stored: listed whenever the flag is on.
pub const UI_CATALOG_METHODS: &[&str] = &["ui.catalog", "ui.views.validate"];

/// The reads of a person's own views (2.141): listed by a daemon that keeps views.
pub const UI_VIEW_READ_METHODS: &[&str] = &["ui.views.list", "ui.views.get"];

/// A view's data (2.142, #1968): `ui.data.query`, declared in agent-ui-data.ts beside the shapes
/// it answers. Listed by a daemon that keeps views, `--read-only` included.
pub const UI_DATA_METHODS: &[&str] = &["ui.data.query"];

/// Why `ui.data.query` refused a whole call (2.142): `details.reason` of a `UI_VIEW_INVALID`
/// error. The first three are the view methods' own (`UI_VIEW_REFUSALS`), met while reading the
/// revision; `binding-missing` is a binding id the revision does not declare, named in
/// `details.binding`, and nothing was read. A binding the caller may not read is not a refusal:
/// it is that binding's `state` in the answer.
///
/// Past the rate limit the error is `UI_RATE_LIMITED` instead, with `details.retryable: true`,
/// `details.retryAfterMs` and `details.limit` (calls a minute).
pub const UI_DATA_QUERY_REFUSALS: &[&str] = &["missing", "revision-missing", "spec", "binding-missing"];

/// Reading the comments on a view (2.143, #1972): listed by a daemon that keeps views.
pub const UI_FEEDBACK_READ_METHODS: &[&str] = &["ui.feedback.list"];

/// Writing and resolving a comment (2.143, #1972): the person's own acts, never a proposer's.
pub const UI_FEEDBACK_WRITE_METHODS: &[&str] = &["ui.feedback.add", "ui.feedback.resolve"];

/// Every `ui.*` method that writes nothing: what a `--read-only` daemon lists.
pub const UI_READ_METHODS: &[&str] = &[
    "ui.catalog",
    "ui.views.validate",
    "ui.views.list",
    "ui.views.get",
    "ui.data.query",
    "ui.feedback.list",
];

/// The one way a draft or a revision is added (2.141): what a proposer may call.
pub const UI_PROPOSE_METHODS: &[&str] = &["ui.views.save"];

/// The person's own decisions about a view (2.141) and their own words on it (2.143): never a
/// proposer's to call.
pub const UI_MANAGE_METHODS: &[&str] = &[
    "ui.views.activate",
    "ui.views.pin",
    "ui.views.unpin",
    "ui.views.rename",
    "ui.views.delete",
    "ui.feedback.add",
    "ui.feedback.resolve",
];

/// Every `ui.*` method that writes (2.141, 2.143). A `--read-only` daemon lists none.
pub const UI_WRITE_METHODS: &[&str] = &[
    "ui.views.save",
    "ui.views.activate",
    "ui.views.pin",
    "ui.views.unpin",
    "ui.views.rename",
    "ui.views.delete",
    "ui.feedback.add",
    "ui.feedback.resolve",
];

/// Every `ui.*` method this protocol version declares.
pub const UI_METHODS: &[&str] = &[
    "ui.catalog",
    "ui.views.validate",
    "ui.views.list",
    "ui.views.get",
    "ui.data.query",
    "ui.feedback.list",
    "ui.views.save",
    "ui.views.activate",
    "ui.views.pin",
    "ui.views.unpin",
    "ui.views.rename",
    "ui.views.delete",
    "ui.feedback.add",
    "ui.feedback.resolve",
];

/// Every grant of agent-designed UI. The owner preset holds them all while the flag is on.
pub const UI_GRANTS: &[&str] = &["ui.read", "ui.propose", "ui.manage", "ui.data.read"];

/// What a proposer holds, and all it holds of these grants: an outside agent's credential, or
/// the coordinator's gateway. It reaches no `ui.manage` method and no `ui.data.read` method
/// through any route: it can read a view's spec and never what the view shows.
pub const UI_PROPOSER_GRANTS: &[&str] = &["ui.read", "ui.propose"];

/// The type of [`UI_VIEW_QUOTAS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiViewQuotas {
    pub views: i64,
    pub drafts: i64,
    pub revisions: i64,
    pub draft_days: i64,
    pub note_chars: i64,
    pub feedback_chars: i64,
    pub feedback: i64,
    pub addresses: i64,
}

/// What the daemon keeps of a person's views (2.141, #1967). The per-view bounds are the
/// journal's (`UI_VIEW_LIMITS` in core); the per-owner ones are the view service's.
pub const UI_VIEW_QUOTAS: UiViewQuotas = UiViewQuotas {
    views: 100,
    drafts: 20,
    revisions: 50,
    draft_days: 14,
    note_chars: 500,
    feedback_chars: 1_000,
    feedback: 200,
    addresses: 50,
};

/// Why a view method refused: `details.reason` of a `UI_VIEW_INVALID` error.
///
/// - `missing`: no such view for this caller. A view that is another principal's, one that was
/// deleted and an id nobody ever used all answer this, with the same message.
/// - `spec`: the spec does not validate. `details.issues` holds the validator's issues, and
/// nothing was written.
/// - `revision-stale`: `expectedRevision` is not the view's latest. `details.latestRevision` and
/// `details.currentRevision` say where the view is; read it again and save over that.
/// - `revision-missing`: the view holds no such revision (never written, or dropped by the quota).
/// - `quota`: over a bound in `UI_VIEW_QUOTAS`. `details.limit` names the bound, and `details.quota`
/// which one (`views`, `drafts` or, from 2.143, `feedback`), when the service holds it.
/// - `unchanged`: the call would change nothing (already pinned, already current and kept, the
/// same title, the same spec as the latest revision, a comment already resolved).
/// - `feedback-missing` (2.143): the view holds no such comment, or a save's `addresses` names one
/// that is not open. `details.feedbackId` names it, and nothing was written.
pub const UI_VIEW_REFUSALS: &[&str] = &[
    "missing",
    "spec",
    "revision-stale",
    "revision-missing",
    "quota",
    "unchanged",
    "feedback-missing",
];

/// Why a feedback method refused (2.143): `details.reason` of a `UI_VIEW_INVALID` error. All but
/// one are the view methods' own (`UI_VIEW_REFUSALS`). `node-missing` is `ui.feedback.add` naming
/// a `nodeId` the revision's spec does not hold (`details.viewId`, `details.revision`,
/// `details.nodeId`); nothing was written.
pub const UI_FEEDBACK_REFUSALS: &[&str] = &[
    "missing",
    "revision-missing",
    "node-missing",
    "feedback-missing",
    "quota",
    "unchanged",
];

/// The routes a daemon records an agent's revision by (2.144), each read from the call it
/// verified and never from a request:
/// - `credential`: a call over HTTP or a socket on a credential that may propose and not manage
/// (an outside agent's, the MCP operator adapter's). The daemon knows the credential, which the
/// author's `credentialId` names; it does not know which program held it, and says no more.
/// - `coordinator`: the daemon's own coordinator gateway, for one thread's hosted session. Only
/// this route carries a `threadId`.
///
/// `author.via` is output only. A reader takes any route word (`UiViewAuthorSchema`), so a later
/// route does not break it.
pub const UI_VIEW_ROUTES: &[&str] = &["credential", "coordinator"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiCatalogParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiCatalogField {
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id_kind: Option<String>,
    pub description: String,
}

impl UiCatalogField {
    /// The fields without a default. The others have theirs.
    pub fn new(r#type: String, description: String) -> Self {
        Self {
            r#type,
            id_kind: None,
            description,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiCatalogShape {
    /// Field name to its type. A node may name only these, and `$count` on `rows`.
    pub fields: IndexMap<String, UiCatalogField>,
    /// `rows` and `groups`: the most items one binding answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    /// `rows`: what a binding with no `limit` answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<i64>,
    /// `groups`: the field a group is keyed by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl UiCatalogShape {
    /// The fields without a default. The others have theirs.
    pub fn new(fields: IndexMap<String, UiCatalogField>) -> Self {
        Self {
            fields,
            max: None,
            default: None,
            key: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiCatalogComponent {
    pub kind: String,
    /// The spec minor the kind arrived in.
    pub since: i64,
    pub summary: String,
    pub children: bool,
    /// The data shapes the kind draws; absent for layout and prose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Vec<String>>,
    /// JSON Schema of the node's keys beside `id`, `kind` and `children`.
    pub props: IndexMap<String, Value>,
}

impl UiCatalogComponent {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: String, since: i64, summary: String, children: bool, props: IndexMap<String, Value>) -> Self {
        Self {
            kind,
            since,
            summary,
            children,
            data: None,
            props,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiCatalogSource {
    pub id: String,
    pub since: i64,
    pub summary: String,
    /// The daemon method the source reads, as the viewer.
    pub method: String,
    /// The permission that method needs; a viewer without it sees "no access" for the binding.
    pub permission: String,
    /// JSON Schema of the binding's `params`.
    pub params: IndexMap<String, Value>,
    pub shapes: IndexMap<String, UiCatalogShape>,
    /// Notifications that make an answer stale.
    pub refresh_on: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiCatalogBody {
    /// The spec version this daemon accepts: this `major`, and minors up to this one.
    pub spec: ProtocolVersion,
    /// What each spec minor added.
    pub minors: Vec<UiCatalogBodyMinors>,
    pub limits: IndexMap<String, f64>,
    pub data_limits: IndexMap<String, f64>,
    /// Field type to the presentations (`as`) it allows; the first is the default.
    pub presentations: IndexMap<String, Vec<String>>,
    pub id_kinds: Vec<String>,
    pub shapes: Vec<String>,
    /// The relative windows a binding may filter by.
    pub windows: Vec<String>,
    /// The field every `rows` binding has beside its source's own.
    pub count_field: String,
    pub components: Vec<UiCatalogComponent>,
    pub sources: Vec<UiCatalogSource>,
    /// One valid spec, as a worked example.
    pub example: IndexMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiCatalogResult {
    /// The spec version this daemon accepts: this `major`, and minors up to this one.
    pub spec: ProtocolVersion,
    /// What each spec minor added.
    pub minors: Vec<UiCatalogBodyMinors>,
    pub limits: IndexMap<String, f64>,
    pub data_limits: IndexMap<String, f64>,
    /// Field type to the presentations (`as`) it allows; the first is the default.
    pub presentations: IndexMap<String, Vec<String>>,
    pub id_kinds: Vec<String>,
    pub shapes: Vec<String>,
    /// The relative windows a binding may filter by.
    pub windows: Vec<String>,
    /// The field every `rows` binding has beside its source's own.
    pub count_field: String,
    pub components: Vec<UiCatalogComponent>,
    pub sources: Vec<UiCatalogSource>,
    /// One valid spec, as a worked example.
    pub example: IndexMap<String, Value>,
    pub as_of: String,
}

/// `spec` is anything at all: the validator, not the params schema, decides what is wrong with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewsValidateParams {
    pub spec: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UiViewsValidateResult {
    Valid(UiViewsValidateResultValid),
    NotValid(UiViewsValidateResultNotValid),
}

impl<'de> Deserialize<'de> for UiViewsValidateResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("valid").and_then(Value::as_bool) {
            Some(true) => types::read(value).map(Self::Valid),
            Some(false) => types::read(value).map(Self::NotValid),
            _ => Err(types::unknown_tag("UiViewsValidateResult", "valid", &value)),
        }
    }
}

impl UiViewsValidateResult {
    pub fn as_of(&self) -> &str {
        match self {
            Self::Valid(inner) => &inner.as_of,
            Self::NotValid(inner) => &inner.as_of,
        }
    }
}

impl From<UiViewsValidateResultValid> for UiViewsValidateResult {
    fn from(value: UiViewsValidateResultValid) -> Self {
        Self::Valid(value)
    }
}

impl From<UiViewsValidateResultNotValid> for UiViewsValidateResult {
    fn from(value: UiViewsValidateResultNotValid) -> Self {
        Self::NotValid(value)
    }
}

/// One revision without its spec: what a history lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewRevisionInfo {
    pub number: i64,
    /// `sha256:` and the hex digest of the spec's canonical JSON. Two revisions with one digest are one spec.
    pub digest: String,
    /// Who saved it, as the daemon recorded it from the call it verified, never from the request:
    /// `person` when the credential holds `ui.manage` and the call came from the person's own
    /// client, `agent` for every other save (a proposer's credential, the coordinator's gateway).
    /// `credentialId` names the credential the save came through. From 2.144 an agent's `via` names
    /// the route the daemon verified (`UI_VIEW_ROUTES`) and, for the coordinator's gateway, the
    /// thread whose session made the call. No request sets any of it.
    pub author: UiViewAuthor,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The comments this revision said it addresses (2.143), by feedback id; absent when it named
    /// none. A comment named here may since have been resolved or dropped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
}

impl UiViewRevisionInfo {
    /// The fields without a default. The others have theirs.
    pub fn new(number: i64, digest: String, author: UiViewAuthor, at: String) -> Self {
        Self {
            number,
            digest,
            author,
            at,
            note: None,
            addresses: None,
        }
    }
}

/// A view without any spec: what a list shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewSummary {
    pub id: String,
    pub title: String,
    /// `draft` until its owner keeps it (by activating a revision or pinning).
    pub status: UiViewStatus,
    pub pinned: bool,
    /// The revision the person sees. Only their own `ui.views.activate` moves it.
    pub current_revision: i64,
    /// The newest revision saved. Greater than `currentRevision` while a proposal waits.
    pub latest_revision: i64,
    /// Who saved the latest revision, and when.
    pub latest: UiViewSummaryLatest,
    /// The view journal's last sequence number: what `ui.changed` names.
    pub seq: i64,
    pub created_at: String,
    pub updated_at: String,
    /// A draft only: when the daemon removes it unless it is kept or changed first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// How many comments on the view nobody resolved yet (2.143), addressed ones included. Absent
    /// from a daemon before 2.143; a daemon from 2.143 on always sends it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_feedback: Option<i64>,
    /// The coordinator thread the view belongs to (2.144): the thread of the newest revision the
    /// view holds that the daemon's own coordinator gateway saved for a thread's session. Derived
    /// from the verified call alone: a save over HTTP or a socket never sets it, whatever it sends.
    /// Absent for a view no thread proposed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

impl UiViewSummary {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        title: String,
        status: UiViewStatus,
        pinned: bool,
        current_revision: i64,
        latest_revision: i64,
        latest: UiViewSummaryLatest,
        seq: i64,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            title,
            status,
            pinned,
            current_revision,
            latest_revision,
            latest,
            seq,
            created_at,
            updated_at,
            expires_at: None,
            open_feedback: None,
            thread_id: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsListParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<UiViewStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// Only the views that belong to this coordinator thread (2.144), as the daemon bound them.
    /// A filter over the caller's own views: it selects, and widens nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsListResult {
    /// The caller's own views, most recently changed first. Never another principal's.
    pub views: Vec<UiViewSummary>,
    pub quotas: UiViewsListResultQuotas,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsGetParams {
    pub view_id: String,
    /// Which revision's spec to answer; the current one when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
}

impl UiViewsGetParams {
    /// The fields without a default. The others have theirs.
    pub fn new(view_id: String) -> Self {
        Self {
            view_id,
            revision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsGetResult {
    /// The view after the save; `status` says whether it is still a draft.
    pub view: UiViewSummary,
    pub revision: UiViewsGetResultRevision,
    /// Every revision the view still holds, oldest first, without specs.
    pub history: Vec<UiViewRevisionInfo>,
    pub as_of: String,
}

/// `ui.views.save`. Without `viewId` it creates a view: a draft whose first revision is current,
/// titled by the spec's `title`. With `viewId` it appends a revision, and `expectedRevision` must
/// be the view's latest as the writer read it.
///
/// The spec is validated with `validateUiSpec` first. A save never moves the current revision,
/// whoever makes it: the person does that with `ui.views.activate`.
///
/// From 2.143 a new revision may name the open comments it addresses (`addresses`). Each is then
/// marked `addressedIn` this revision and stays open: only the person resolves a comment. One
/// that is not an open comment of this view refuses the whole save (`feedback-missing`).
///
/// Nothing here says who is saving or by what route. The daemon reads that from the call it
/// verified (the credential, its grants, the transport), and these strict params refuse any key
/// that would claim it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsSaveParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
    /// Any JSON; the validator decides.
    pub spec: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Feedback ids of open comments on this view that the revision addresses (2.143).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
}

impl UiViewsSaveParams {
    /// The fields without a default. The others have theirs.
    pub fn new(spec: Value) -> Self {
        Self {
            view_id: None,
            expected_revision: None,
            spec,
            note: None,
            addresses: None,
        }
    }
}

/// What `propose_ui_view` takes (2.144, #1973): `ui.views.save` as a model may call it, field for
/// field. Nothing in it says who is proposing, by what route or from which thread, and no host
/// adds any of that to the call: the daemon records a proposal as agent-authored because the
/// call it verified holds no `ui.manage`, and the thread only when its own gateway bound one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiProposeViewParams {
    /// The view to revise, with `expectedRevision`; neither, to propose a new view (a draft).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    /// The view's latest revision as the proposer read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
    /// The view spec. Validate it first with `validate_ui_view`.
    pub spec: Value,
    /// What this revision changes, in a few plain words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Ids of open comments on the view that this revision addresses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
}

impl UiProposeViewParams {
    /// The fields without a default. The others have theirs.
    pub fn new(spec: Value) -> Self {
        Self {
            view_id: None,
            expected_revision: None,
            spec,
            note: None,
            addresses: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsSaveResult {
    /// The view after the save; `status` says whether it is still a draft.
    pub view: UiViewSummary,
    /// The revision this call wrote.
    pub revision: i64,
    pub created: bool,
    /// Advice from the validator that did not refuse the spec.
    pub warnings: Vec<UiSpecIssueRead>,
    pub as_of: String,
}

/// `ui.views.activate`: make a revision the one the person sees. Keeps a draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsActivateParams {
    pub view_id: String,
    /// The revision this call wrote.
    pub revision: i64,
}

/// `ui.views.pin` (which keeps a draft) and `ui.views.unpin`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsPinParams {
    pub view_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsRenameParams {
    pub view_id: String,
    pub title: String,
}

/// What activate, pin, unpin and rename answer: the view after the change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewResult {
    /// The view after the save; `status` says whether it is still a draft.
    pub view: UiViewSummary,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsDeleteResult {
    pub view_id: String,
    /// Journal events whose copy of the view's title, specs, notes and comments this call emptied.
    pub purged: i64,
    /// Where copies may remain, which the daemon cannot reach.
    pub remains: Vec<UiViewsDeleteResultRemains>,
    pub as_of: String,
}

/// One comment, as the daemon answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewFeedbackItem {
    /// The feedback id: what `ui.feedback.resolve` and a save's `addresses` name.
    pub id: String,
    /// The revision this call wrote.
    pub revision: i64,
    /// The component it points at, by node id in that revision's spec; the whole view when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub text: String,
    /// Who saved it, as the daemon recorded it from the call it verified, never from the request:
    /// `person` when the credential holds `ui.manage` and the call came from the person's own
    /// client, `agent` for every other save (a proposer's credential, the coordinator's gateway).
    /// `credentialId` names the credential the save came through. From 2.144 an agent's `via` names
    /// the route the daemon verified (`UI_VIEW_ROUTES`) and, for the coordinator's gateway, the
    /// thread whose session made the call. No request sets any of it.
    pub author: UiViewAuthor,
    pub at: String,
    /// The latest revision that said it addresses this comment. It is still open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addressed_in: Option<i64>,
    /// When its owner resolved it; absent while it is open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

impl UiViewFeedbackItem {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, revision: i64, text: String, author: UiViewAuthor, at: String) -> Self {
        Self {
            id,
            revision,
            node_id: None,
            text,
            author,
            at,
            addressed_in: None,
            resolved_at: None,
        }
    }
}

/// `ui.feedback.list`: the comments on one of the caller's own views.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiFeedbackListParams {
    pub view_id: String,
    /// `true`: only the open ones. `false`: only the resolved ones. Absent: both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<bool>,
}

impl UiFeedbackListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(view_id: String) -> Self {
        Self { view_id, open: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiFeedbackListResult {
    /// The view after the save; `status` says whether it is still a draft.
    pub view: UiViewSummary,
    /// Oldest first.
    pub feedback: Vec<UiViewFeedbackItem>,
    pub as_of: String,
}

/// `ui.feedback.add`: comment on a revision the view holds, or on one of its components.
/// `nodeId` must be a node of that revision's spec.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiFeedbackAddParams {
    pub view_id: String,
    /// The revision this call wrote.
    pub revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub text: String,
}

impl UiFeedbackAddParams {
    /// The fields without a default. The others have theirs.
    pub fn new(view_id: String, revision: i64, text: String) -> Self {
        Self {
            view_id,
            revision,
            node_id: None,
            text,
        }
    }
}

/// `ui.feedback.resolve`: the person says a comment is dealt with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiFeedbackResolveParams {
    pub view_id: String,
    pub feedback_id: String,
}

/// What add and resolve answer: the comment after the change, and its view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiFeedbackResult {
    pub feedback: UiViewFeedbackItem,
    /// The view after the save; `status` says whether it is still a draft.
    pub view: UiViewSummary,
    pub as_of: String,
}

/// A view spec as it travels: a JSON object the receiver validates before use.
pub type UiSpecJson = IndexMap<String, Value>;

/// What each spec minor added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiCatalogBodyMinors {
    pub minor: i64,
    pub added: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsValidateResultValid {
    /// The spec as the validator read it.
    pub spec: IndexMap<String, Value>,
    /// Advice that does not refuse the spec (sentence case, no emoji).
    pub warnings: Vec<UiSpecIssueRead>,
    pub as_of: String,
}

impl Serialize for UiViewsValidateResultValid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("valid", &true)?;
        map.serialize_entry("spec", &self.spec)?;
        map.serialize_entry("warnings", &self.warnings)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl UiViewsValidateResultValid {
    pub const VALID: bool = true;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsValidateResultNotValid {
    pub issues: Vec<UiSpecIssueRead>,
    pub as_of: String,
}

impl Serialize for UiViewsValidateResultNotValid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("valid", &false)?;
        map.serialize_entry("issues", &self.issues)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl UiViewsValidateResultNotValid {
    pub const VALID: bool = false;
}

/// A view's title as a person may set it: one line under the spec's text rules.
pub type UiViewTitleParam = String;

/// A change note: what this revision changes, in the author's words. Up to eight lines.
pub type UiViewNoteParam = String;

/// A comment's id (2.143): the id of the journal event that recorded it, `vev_` and a ULID. Minted
/// by the daemon; a client only ever echoes one it was given.
pub type UiFeedbackId = String;

/// Who saved the latest revision, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewSummaryLatest {
    /// Who saved it, as the daemon recorded it from the call it verified, never from the request:
    /// `person` when the credential holds `ui.manage` and the call came from the person's own
    /// client, `agent` for every other save (a proposer's credential, the coordinator's gateway).
    /// `credentialId` names the credential the save came through. From 2.144 an agent's `via` names
    /// the route the daemon verified (`UI_VIEW_ROUTES`) and, for the coordinator's gateway, the
    /// thread whose session made the call. No request sets any of it.
    pub author: UiViewAuthor,
    pub at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewsListResultQuotas {
    pub views: i64,
    pub drafts: i64,
    pub revisions: i64,
    pub draft_days: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewsGetResultRevision {
    pub number: i64,
    /// `sha256:` and the hex digest of the spec's canonical JSON. Two revisions with one digest are one spec.
    pub digest: String,
    /// Who saved it, as the daemon recorded it from the call it verified, never from the request:
    /// `person` when the credential holds `ui.manage` and the call came from the person's own
    /// client, `agent` for every other save (a proposer's credential, the coordinator's gateway).
    /// `credentialId` names the credential the save came through. From 2.144 an agent's `via` names
    /// the route the daemon verified (`UI_VIEW_ROUTES`) and, for the coordinator's gateway, the
    /// thread whose session made the call. No request sets any of it.
    pub author: UiViewAuthor,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The comments this revision said it addresses (2.143), by feedback id; absent when it named
    /// none. A comment named here may since have been resolved or dropped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    /// The spec as the validator read it.
    pub spec: IndexMap<String, Value>,
    /// Present when this daemon's validator no longer accepts the stored spec (it was saved by a
    /// build with a newer catalog). A client draws nothing from a spec that carries issues.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issues: Option<Vec<UiSpecIssueRead>>,
}

impl UiViewsGetResultRevision {
    /// The fields without a default. The others have theirs.
    pub fn new(number: i64, digest: String, author: UiViewAuthor, at: String, spec: IndexMap<String, Value>) -> Self {
        Self {
            number,
            digest,
            author,
            at,
            note: None,
            addresses: None,
            spec,
            issues: None,
        }
    }
}

pub type UiViewsDeleteParams = UiViewsPinParams;

orrery_schema::string_enum! {
    /// Where copies may remain, which the daemon cannot reach.
    pub enum UiViewsDeleteResultRemains {
        Backups = "backups",
        ExportedCopies = "exported-copies",
    }
}

/// A person's comments on a view (2.143, #1972).
///
/// A comment is anchored to the revision it was written on and, optionally, to one component of
/// that revision by its node id. Node ids are the spec's own (`UiIdSchema`), so a comment on
/// revision 2's `active-table` still points at `active-table` in revision 3 when that revision
/// keeps the id. A client drawing another revision anchors a comment to the node of the same id
/// when the revision has one, and to the view as a whole when it does not; the daemon stores the
/// anchor as written and never moves it.
///
/// A comment is **open** until its owner resolves it (`resolvedAt`). A later revision may say it
/// addresses the comment (`ui.views.save`, `addresses`): the comment then carries `addressedIn`
/// and is still open. Nothing reopens a resolved comment; a person who disagrees with how one was
/// addressed leaves it open or writes another.
///
/// The text is the person's own words, under the spec's text rules (`uiText`): NFC, trimmed, at
/// most `UI_VIEW_QUOTAS.feedbackChars` characters and `UI_LIMITS.noteLines` lines broken with
/// `\n`, and no control, bidirectional, zero-width or other invisible character, so what an agent
/// later reads is what the person saw. A client normalizes and trims before it sends.
pub type UiFeedbackTextParam = String;

/// `UiSpecJsonSchema`
pub static UI_SPEC_JSON_SCHEMA: Schema = Schema::at(&super::GRAPH, 1465);
/// `JsonSchemaSchema`
pub static JSON_SCHEMA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1466);
/// `UiCatalogParamsSchema`
pub static UI_CATALOG_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1467);
/// `UiCatalogFieldSchema`
pub static UI_CATALOG_FIELD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1468);
/// `UiCatalogShapeSchema`
pub static UI_CATALOG_SHAPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1470);
/// `UiCatalogComponentSchema`
pub static UI_CATALOG_COMPONENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1471);
/// `UiCatalogSourceSchema`
pub static UI_CATALOG_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1473);
/// `UiCatalogBodySchema`
pub static UI_CATALOG_BODY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1480);
/// `UiCatalogResultSchema`
pub static UI_CATALOG_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1481);
/// `UiViewsValidateParamsSchema`
pub static UI_VIEWS_VALIDATE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1482);
/// `UiViewsValidateResultSchema`
pub static UI_VIEWS_VALIDATE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1487);
/// `UiViewTitleParamSchema`
pub static UI_VIEW_TITLE_PARAM_SCHEMA: Schema = Schema::at(&super::GRAPH, 1488);
/// `UiViewNoteParamSchema`
pub static UI_VIEW_NOTE_PARAM_SCHEMA: Schema = Schema::at(&super::GRAPH, 1489);
/// `RevisionNumber`
pub static REVISION_NUMBER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1490);
/// `UiFeedbackIdSchema`
pub static UI_FEEDBACK_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1491);
/// `UiViewRevisionInfoSchema`
pub static UI_VIEW_REVISION_INFO_SCHEMA: Schema = Schema::at(&super::GRAPH, 1494);
/// `UiViewSummarySchema`
pub static UI_VIEW_SUMMARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1498);
/// `UiViewsListParamsSchema`
pub static UI_VIEWS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1500);
/// `UiViewsListResultSchema`
pub static UI_VIEWS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1503);
/// `UiViewsGetParamsSchema`
pub static UI_VIEWS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1505);
/// `UiViewsGetResultSchema`
pub static UI_VIEWS_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1509);
/// `UiViewsSaveParamsSchema`
pub static UI_VIEWS_SAVE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1514);
/// `UiProposeViewParamsSchema`
pub static UI_PROPOSE_VIEW_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1517);
/// `UiViewsSaveResultSchema`
pub static UI_VIEWS_SAVE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1518);
/// `UiViewsActivateParamsSchema`
pub static UI_VIEWS_ACTIVATE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1519);
/// `UiViewsPinParamsSchema`
pub static UI_VIEWS_PIN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1520);
/// `UiViewsRenameParamsSchema`
pub static UI_VIEWS_RENAME_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1521);
/// `UiViewResultSchema`
pub static UI_VIEW_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1522);
/// `UiViewsDeleteParamsSchema`
pub static UI_VIEWS_DELETE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1523);
/// `UiViewsDeleteResultSchema`
pub static UI_VIEWS_DELETE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1526);
/// `UiFeedbackTextParamSchema`
pub static UI_FEEDBACK_TEXT_PARAM_SCHEMA: Schema = Schema::at(&super::GRAPH, 1527);
/// `UiViewFeedbackItemSchema`
pub static UI_VIEW_FEEDBACK_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 1528);
/// `UiFeedbackListParamsSchema`
pub static UI_FEEDBACK_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1529);
/// `UiFeedbackListResultSchema`
pub static UI_FEEDBACK_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1531);
/// `UiFeedbackAddParamsSchema`
pub static UI_FEEDBACK_ADD_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1532);
/// `UiFeedbackResolveParamsSchema`
pub static UI_FEEDBACK_RESOLVE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1533);
/// `UiFeedbackResultSchema`
pub static UI_FEEDBACK_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1534);
orrery_schema::parsed!(UiCatalogParams, UI_CATALOG_PARAMS_SCHEMA);
orrery_schema::parsed!(UiCatalogField, UI_CATALOG_FIELD_SCHEMA);
orrery_schema::parsed!(UiCatalogShape, UI_CATALOG_SHAPE_SCHEMA);
orrery_schema::parsed!(UiCatalogComponent, UI_CATALOG_COMPONENT_SCHEMA);
orrery_schema::parsed!(UiCatalogSource, UI_CATALOG_SOURCE_SCHEMA);
orrery_schema::parsed!(UiCatalogBody, UI_CATALOG_BODY_SCHEMA);
orrery_schema::parsed!(UiCatalogResult, UI_CATALOG_RESULT_SCHEMA);
orrery_schema::parsed!(UiViewsValidateParams, UI_VIEWS_VALIDATE_PARAMS_SCHEMA);
orrery_schema::parsed!(UiViewsValidateResult, UI_VIEWS_VALIDATE_RESULT_SCHEMA);
orrery_schema::parsed!(UiViewRevisionInfo, UI_VIEW_REVISION_INFO_SCHEMA);
orrery_schema::parsed!(UiViewSummary, UI_VIEW_SUMMARY_SCHEMA);
orrery_schema::parsed!(UiViewsListParams, UI_VIEWS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(UiViewsListResult, UI_VIEWS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(UiViewsGetParams, UI_VIEWS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(UiViewsGetResult, UI_VIEWS_GET_RESULT_SCHEMA);
orrery_schema::parsed!(UiViewsSaveParams, UI_VIEWS_SAVE_PARAMS_SCHEMA);
orrery_schema::parsed!(UiProposeViewParams, UI_PROPOSE_VIEW_PARAMS_SCHEMA);
orrery_schema::parsed!(UiViewsSaveResult, UI_VIEWS_SAVE_RESULT_SCHEMA);
orrery_schema::parsed!(UiViewsActivateParams, UI_VIEWS_ACTIVATE_PARAMS_SCHEMA);
orrery_schema::parsed!(UiViewsPinParams, UI_VIEWS_PIN_PARAMS_SCHEMA);
orrery_schema::parsed!(UiViewsRenameParams, UI_VIEWS_RENAME_PARAMS_SCHEMA);
orrery_schema::parsed!(UiViewResult, UI_VIEW_RESULT_SCHEMA);
orrery_schema::parsed!(UiViewsDeleteResult, UI_VIEWS_DELETE_RESULT_SCHEMA);
orrery_schema::parsed!(UiViewFeedbackItem, UI_VIEW_FEEDBACK_ITEM_SCHEMA);
orrery_schema::parsed!(UiFeedbackListParams, UI_FEEDBACK_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(UiFeedbackListResult, UI_FEEDBACK_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(UiFeedbackAddParams, UI_FEEDBACK_ADD_PARAMS_SCHEMA);
orrery_schema::parsed!(UiFeedbackResolveParams, UI_FEEDBACK_RESOLVE_PARAMS_SCHEMA);
orrery_schema::parsed!(UiFeedbackResult, UI_FEEDBACK_RESULT_SCHEMA);
