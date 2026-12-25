//! Every `Schema.safeParse` this crate makes, and the other things it asks of the generated
//! schemas, in one place: `None` where TypeScript's `success` is false.
//!
//! The bodies are stand-ins until SCHEMA's generated types and schema runtime land. They accept what
//! the schema accepts of well-formed input and check the fields this crate reads.

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject, json};
use orrery_js::{json, regexp};
use orrery_model::{
    COORDINATOR_MANDATE_ACTIONS_MAX, COORDINATOR_MANDATE_MINUTES_MAX, COORDINATOR_MANDATE_RUNS_MAX,
    COORDINATOR_MANDATE_WORKFLOWS_MAX, COORDINATOR_NOTIFY_BODY_MAX, COORDINATOR_NOTIFY_TITLE_MAX,
    COORDINATOR_WATCH_MINUTES_MAX,
};
use orrery_model::{CoordinatorMandateScopeTools, CoordinatorNotifyLinkKind, CoordinatorWatchCondition};
use orrery_protocol::{
    COORDINATOR_ACTION_ID, COORDINATOR_PUBLISH_TEMPLATES_MAX, CoordinatorProposedView, CoordinatorProposedViewKind,
    CoordinatorRelayStartRequest, CoordinatorReviewedPublish, CoordinatorReviewedPublishWrites, HelloResult,
    OperatorDiscovery, OperatorTarget,
};
use serde::de::DeserializeOwned;

use crate::memory::{MemoryProposal, MemorySearchArgs};
use crate::pending::{
    MEMORY_PROPOSAL_TEXT_CHARS, MEMORY_PROPOSAL_WHY_CHARS, MEMORY_SEARCH_LIMIT, MEMORY_SEARCH_MAX_LIMIT,
    MEMORY_SEARCH_MAX_QUERY_CHARS,
};
use crate::value::{get, object, text};

fn typed<T: DeserializeOwned>(value: &Json) -> Option<T> {
    json::from_value(value.clone()).ok()
}

/// `InputsListResultSchema.safeParse`: `{ inputs }`, each input in the schema's shape.
pub(crate) fn inputs_list_result(value: &Json) -> Option<Json> {
    get(value, "inputs")?.as_array()?;
    Some(value.clone())
}

/// `elicitationOf`: the form an agent question carries in its `human.requested` context.
pub(crate) fn elicitation_of(context: Option<&Json>) -> Option<Json> {
    let form = get(context?, "elicitation")?;
    form.is_object().then(|| form.clone())
}

/// `OperatorTargetSchema.safeParse`.
pub(crate) fn operator_target(value: &Json) -> Option<OperatorTarget> {
    let target: OperatorTarget = typed(value)?;
    (is_uuid(&target.workspace_id) && is_uuid(&target.instance_id)).then_some(target)
}

/// `HelloResultSchema.safeParse`.
pub(crate) fn hello_result(value: &Json) -> Option<HelloResult> {
    typed(value)
}

/// `OperatorDiscoverySchema.safeParse`.
pub(crate) fn operator_discovery(value: &Json) -> Option<OperatorDiscovery> {
    let discovery: OperatorDiscovery = typed(value)?;
    let target = &discovery.target;
    (is_uuid(&target.workspace_id) && is_uuid(&target.instance_id)).then_some(discovery)
}

/// `CoordinatorRelayStartRequestSchema.safeParse`.
pub(crate) fn coordinator_relay_start_request(value: &Json) -> Option<Json> {
    let request: CoordinatorRelayStartRequest = typed(value)?;
    let named = COORDINATOR_ACTION_ID.test(&request.coordinator.action_id);
    let store = &request.target;
    if !named || !is_uuid(&store.workspace_id) || !is_uuid(&store.instance_id) {
        return None;
    }
    Some(json::to_value(&request))
}

/// `z.uuid()`: an RFC 9562 id of any version, the nil id or the max id.
pub(crate) fn is_uuid(text: &str) -> bool {
    regexp!(
        "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    )
    .test(text)
}

/// `UiViewIdSchema`.
pub(crate) fn is_ui_view_id(text: &str) -> bool {
    regexp!("^view_[0-9A-HJKMNP-TV-Z]{26}$").test(text)
}

/// What `WorkflowDraftReviewSchema` reads of a review.
pub(crate) struct WorkflowDraftReview {
    pub revision: i64,
    pub base_version: String,
    pub next_version: String,
    pub base_text: String,
    pub text: String,
    pub review_token: String,
    pub writes: Option<CoordinatorReviewedPublishWrites>,
}

/// `WorkflowDraftReviewSchema.safeParse`.
pub(crate) fn workflow_draft_review(value: &Json) -> Option<WorkflowDraftReview> {
    let field = |key| text(value, key).map(str::to_owned);
    Some(WorkflowDraftReview {
        revision: get(value, "revision")?.as_i64()?,
        base_version: field("baseVersion")?,
        next_version: field("nextVersion")?,
        base_text: field("baseText")?,
        text: field("text")?,
        review_token: field("reviewToken")?,
        writes: get(value, "writes")
            .map(typed)
            .map_or(Some(None), |read| read.map(Some))?,
    })
}

/// `CoordinatorReviewedPublishSchema.safeParse`.
pub(crate) fn coordinator_reviewed_publish(value: &Json) -> Option<CoordinatorReviewedPublish> {
    let reviewed: CoordinatorReviewedPublish = typed(value)?;
    reviewed_publish_fits(&reviewed).then_some(reviewed)
}

/// The bounds of `CoordinatorReviewedPublishSchema` over its shape.
pub(crate) fn reviewed_publish_fits(reviewed: &CoordinatorReviewedPublish) -> bool {
    let writes = &reviewed.writes;
    !reviewed.workflow_id.is_empty()
        && reviewed.revision >= 0
        && !reviewed.draft_created_at.is_empty()
        && (1..=128).contains(&orrery_js::string::code_point_len(&reviewed.review_token))
        && !writes.path.is_empty()
        && writes.templates.len() as i64 <= COORDINATOR_PUBLISH_TEMPLATES_MAX
        && writes
            .templates
            .iter()
            .all(|template| !template.id.is_empty() && !template.path.is_empty())
        && !writes.layout.path.is_empty()
}

/// `WorkflowDraftPublishResultSchema.safeParse`: the parts a receipt names.
pub(crate) struct WorkflowDraftPublishResult {
    pub workflow_id: String,
    pub version: String,
    pub outcome: String,
    pub active_generation: String,
}

pub(crate) fn workflow_draft_publish_result(value: &Json) -> Option<WorkflowDraftPublishResult> {
    let apply = get(value, "apply")?;
    Some(WorkflowDraftPublishResult {
        workflow_id: text(value, "workflowId")?.to_owned(),
        version: text(value, "version")?.to_owned(),
        outcome: text(apply, "outcome")?.to_owned(),
        active_generation: text(get(apply, "status")?, "activeGeneration")?.to_owned(),
    })
}

/// `CoordinatorProposedViewSchema.safeParse`.
pub(crate) fn coordinator_proposed_view(value: &Json) -> Option<CoordinatorProposedView> {
    let proposed: CoordinatorProposedView = typed(value)?;
    proposed_view_fits(&proposed).then_some(proposed)
}

/// The bounds and the refinement of `CoordinatorProposedViewSchema` over its shape.
pub(crate) fn proposed_view_fits(proposed: &CoordinatorProposedView) -> bool {
    let len = orrery_js::string::code_point_len;
    proposed.view_id.as_deref().is_none_or(is_ui_view_id)
        && proposed.expected_revision.is_none_or(|revision| revision > 0)
        && len(&proposed.title) <= 80
        && proposed.sources.len() <= 16
        && proposed
            .sources
            .iter()
            .all(|source| (1..=64).contains(&len(&source.source)) && (1..=64).contains(&len(&source.permission)))
        && proposed.notes >= 0
        && proposed.components > 0
        && proposed.addresses >= 0
        && proposed.spec_bytes >= 0
        && (proposed.kind == CoordinatorProposedViewKind::Revision)
            == (proposed.view_id.is_some() && proposed.expected_revision.is_some())
}

/// `UiSpecIssue`: what the validator says is wrong with a view's spec, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiSpecIssue {
    pub path: String,
    pub code: String,
    pub message: String,
}

/// `validateUiSpec`: the spec this daemon would save, or its issues.
pub(crate) fn validate_ui_spec(_spec: Option<&Json>) -> Result<Json, Vec<UiSpecIssue>> {
    todo!("SCHEMA: validateUiSpec of packages/protocol/src/agent-ui-spec.ts")
}

/// `uiSpecSources`: the data sources a valid spec reads, with the permission each needs.
pub(crate) fn ui_spec_sources(_spec: &Json) -> Vec<(String, Option<String>)> {
    todo!("SCHEMA: uiSpecSources of packages/protocol/src/agent-ui-spec.ts")
}

/// `uiNodes`: every component of a valid spec, depth first.
pub(crate) fn ui_nodes(spec: &Json) -> Vec<&Json> {
    let mut nodes = Vec::new();
    let mut stack: Vec<&Json> = get(spec, "root").into_iter().collect();
    while let Some(node) = stack.pop() {
        nodes.push(node);
        if let Some(children) = get(node, "children").and_then(Json::as_array) {
            stack.extend(children.iter().rev());
        }
    }
    nodes
}

/// `canonicalJson` of packages/protocol/src/agent-ui-limits.ts.
pub(crate) fn canonical_json(value: &Json) -> String {
    match value {
        Json::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", items.join(","))
        }
        Json::Object(fields) => {
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort_by(|a, b| orrery_js::string::compare(a, b));
            let fields: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{}:{}", json::quote(key), canonical_json(&fields[key])))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        value => json::stringify(value),
    }
}

/// `z.toJSONSchema(z.string().min(1).max(256).optional().describe(…))`: the `daemon` argument of
/// every tool that may name a linked daemon.
fn daemon_argument(description: &str) -> Json {
    json!({ "description": description, "type": "string", "minLength": 1, "maxLength": 256 })
}

/// An id as the coordinator's own tools take one.
fn id_argument() -> Json {
    json!({ "type": "string", "minLength": 1, "maxLength": 256, "pattern": r"^[^\s*?]+$" })
}

/// A tool's arguments as JSON Schema.
pub(crate) type InputSchema = IndexMap<String, Json>;

/// A strict object schema, as `z.toJSONSchema` writes one.
fn strict_object(properties: Json, required: &[&str]) -> InputSchema {
    let schema = object(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    }));
    schema.into_iter().collect()
}

/// `CoordinatorWatchRunArgsSchema`, with `daemon` where linked daemons are configured (#1900).
pub(crate) fn watch_run_input(daemon: Option<&str>) -> InputSchema {
    let mut properties = json!({
        "runId": id_argument(),
        "until": {
            "minItems": 1,
            "maxItems": 3,
            "type": "array",
            "items": { "type": "string", "enum": CoordinatorWatchCondition::ALL },
        },
        "off": { "type": "boolean", "const": true },
        "expiresInMinutes": { "type": "integer", "minimum": 1, "maximum": COORDINATOR_WATCH_MINUTES_MAX },
    });
    if let Some(description) = daemon {
        properties["daemon"] = daemon_argument(description);
    }
    strict_object(properties, &["runId"])
}

/// `CoordinatorNotifyUserArgsSchema`.
pub(crate) fn notify_user_input() -> InputSchema {
    let link = json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": CoordinatorNotifyLinkKind::ALL },
            "id": id_argument(),
            "runId": id_argument(),
        },
        "required": ["kind", "id"],
        "additionalProperties": false,
    });
    strict_object(
        json!({
            "title": {
                "type": "string",
                "minLength": 1,
                "maxLength": COORDINATOR_NOTIFY_TITLE_MAX,
                "pattern": r"^[^\r\n]*$",
            },
            "body": { "type": "string", "minLength": 1, "maxLength": COORDINATOR_NOTIFY_BODY_MAX },
            "link": link,
        }),
        &["title"],
    )
}

/// `CoordinatorMandateRequestSchema`.
pub(crate) fn request_mandate_input() -> InputSchema {
    let ids = |most: i64| json!({ "default": [], "maxItems": most, "type": "array", "items": id_argument() });
    strict_object(
        json!({
            "summary": { "type": "string", "minLength": 1, "maxLength": 500 },
            "tools": {
                "minItems": 1,
                "maxItems": CoordinatorMandateScopeTools::ALL.len(),
                "type": "array",
                "items": { "type": "string", "enum": CoordinatorMandateScopeTools::ALL },
            },
            "workflows": ids(COORDINATOR_MANDATE_WORKFLOWS_MAX),
            "runs": ids(COORDINATOR_MANDATE_RUNS_MAX),
            "maxActions": { "type": "integer", "minimum": 1, "maximum": COORDINATOR_MANDATE_ACTIONS_MAX },
            "expiresInMinutes": { "type": "integer", "minimum": 1, "maximum": COORDINATOR_MANDATE_MINUTES_MAX },
        }),
        &["summary", "tools", "maxActions", "expiresInMinutes"],
    )
}

const MEMORY_KINDS: &[&str] = &["preference", "convention", "lesson", "person", "rationale", "context"];
const MEMORY_TOPIC: &str = "^[a-z0-9]+(?:-[a-z0-9]+)*$";

/// `SearchArgs` of memory.ts.
pub(crate) fn memory_search_input() -> InputSchema {
    strict_object(
        json!({
            "query": {
                "type": "string",
                "minLength": 1,
                "maxLength": MEMORY_SEARCH_MAX_QUERY_CHARS,
                "description": "Words to look for.",
            },
            "limit": {
                "description": format!("How many notes at most (default {MEMORY_SEARCH_LIMIT})."),
                "type": "integer",
                "minimum": 1,
                "maximum": MEMORY_SEARCH_MAX_LIMIT,
            },
        }),
        &["query"],
    )
}

/// `ProposeArgs` of memory.ts.
pub(crate) fn memory_propose_input() -> InputSchema {
    strict_object(
        json!({
            "kind": { "type": "string", "enum": MEMORY_KINDS },
            "text": {
                "type": "string",
                "minLength": 1,
                "maxLength": MEMORY_PROPOSAL_TEXT_CHARS,
                "description": "The note, as an agent should be told it.",
            },
            "why": {
                "description": "Why it holds.",
                "type": "string",
                "maxLength": MEMORY_PROPOSAL_WHY_CHARS,
            },
            "topic": {
                "description": "A kebab-case topic, such as test-runner.",
                "type": "string",
                "maxLength": 64,
                "pattern": MEMORY_TOPIC,
            },
        }),
        &["kind", "text"],
    )
}

/// The fields of a strict object's value: `None` when it is not an object or has another field.
fn strict<'a>(value: &'a Json, keys: &[&str]) -> Option<&'a JsonObject> {
    value
        .as_object()
        .filter(|fields| fields.keys().all(|key| keys.contains(&key.as_str())))
}

/// An optional string field of at most `most` characters: `Err` when it is not one.
fn optional_text(fields: &JsonObject, key: &str, most: usize) -> Result<Option<String>, ()> {
    match fields.get(key) {
        None => Ok(None),
        Some(Json::String(text)) if orrery_js::string::code_point_len(text) <= most => Ok(Some(text.clone())),
        Some(_) => Err(()),
    }
}

/// `SearchArgs.safeParse`.
pub(crate) fn memory_search_args(value: &Json) -> Option<MemorySearchArgs> {
    let fields = strict(value, &["query", "limit"])?;
    let query = optional_text(fields, "query", MEMORY_SEARCH_MAX_QUERY_CHARS)
        .ok()?
        .filter(|query| !query.is_empty())?;
    let limit = match fields.get("limit") {
        None => None,
        Some(limit) => Some(
            limit
                .as_i64()
                .filter(|limit| (1..=MEMORY_SEARCH_MAX_LIMIT).contains(limit))?,
        ),
    };
    Some(MemorySearchArgs { query, limit })
}

/// `ProposeArgs.safeParse`.
pub(crate) fn memory_propose_args(value: &Json) -> Option<MemoryProposal> {
    let fields = strict(value, &["kind", "text", "why", "topic"])?;
    let kind = fields
        .get("kind")?
        .as_str()
        .filter(|kind| MEMORY_KINDS.contains(kind))?;
    let text = orrery_js::string::trim(fields.get("text")?.as_str()?).to_owned();
    if !(1..=MEMORY_PROPOSAL_TEXT_CHARS).contains(&orrery_js::string::code_point_len(&text)) {
        return None;
    }
    let topic = optional_text(fields, "topic", 64).ok()?;
    if topic.as_deref().is_some_and(|topic| !regexp!(MEMORY_TOPIC).test(topic)) {
        return None;
    }
    Some(MemoryProposal {
        kind: kind.to_owned(),
        text,
        why: optional_text(fields, "why", MEMORY_PROPOSAL_WHY_CHARS).ok()?,
        topic,
    })
}
