//! Answers through the coordinator (#1889, C2.5; incubating flag `coordinator`, ADR 0014): what the
//! action gate adds for `respond_to_approval` (`operator.answer`) and `revise_input`
//! (`operator.revise`), both `ask-always`.
//!
//! The coordinator only carries the person's own choice. When the agent asks to answer an input, the
//! gateway reads that input from this daemon's own record (`inputs.list`, as the thread's owner) and
//! either refuses the call or proposes it with the input as Attention shows it, stored under
//! `pending` beside the agent's exact arguments. The approval binds the whole by `argsDigest`; on
//! approval the daemon makes the call as the approver, so the run records the person's own
//! `human.answered` (actor the approver, with `via`).
//!
//! Refused, at the proposal and again when the approved call is made:
//!
//! - an input of kind `permission`, with a link to its card in Attention (`orrery://gate/<inputId>`):
//!   the coordinator never answers a permission ask, and `inputs.answer` refuses it a third time for
//!   any call that carries a coordinator `via`;
//! - any "always" or remember-for-the-session answer: an `always` field anywhere in the arguments, or
//!   an option whose id or label reads as a remembered choice. Only one-time answers pass;
//! - an input that is no longer open (`INPUT_CLOSED`): answered, withdrawn, or, for a live question,
//!   its turn ended. A closed turn is never answered late;
//! - an input that changed under the action (`INPUT_CHANGED`): another step attempt, live
//!   invocation or revision token, other options, another question. A re-asked input is a new input
//!   and needs a new action; the fingerprint stored at the proposal must match the input read now;
//! - a live input owned by another daemon instance, or whose owner is unavailable
//!   (`INPUT_NOT_OWNED`): it is answered only on the daemon that holds its turn;
//! - an option the input does not offer, the option reserved for a revision, and an answer whose
//!   card would not fit an action's arguments (answered in the app instead).
//!
//! Every refusal fails closed: an input list that does not answer or does not parse refuses.
//!
//! From packages/daemon/src/coordinator/answers.ts.

use orrery_base::{Json, JsonObject, Result, json};
use orrery_js::{json, regexp, string, uri};
use orrery_model::COORDINATOR_ACTION_ARGS_MAX;
use orrery_model::elicitation::elicitation_of;
use orrery_protocol::INPUTS_LIST_RESULT_SCHEMA;

use crate::gateway::{coordinator_digest, stable_json};
use crate::value::{get, path, text, text_of, without};

/// The key of an action's arguments that holds the daemon's snapshot of the input it answers.
pub const COORDINATOR_PENDING_KEY: &str = "pending";

/// The link to an input's card in Attention, as the app's route table opens it.
pub fn attention_link(input_id: &str) -> String {
    format!("orrery://gate/{}", uri::encode_component(input_id))
}

/// Whether the tool of `operation` answers an input, so that its action carries the input it answers.
pub fn answers_input(operation: &str) -> bool {
    operation == "answer" || operation == "revise"
}

/// An action's arguments as the agent made the call: without the daemon's snapshot.
pub fn agent_args(args: &JsonObject) -> JsonObject {
    without(args, COORDINATOR_PENDING_KEY)
}

/// Why an answer is refused: a stable code, a message for the agent, and the input's card when known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnswerRefusal {
    pub code: String,
    pub message: String,
    /// The input's card in Attention, for the person to answer there.
    pub link: Option<String>,
}

/// The input as the card shows it, stored in the action's arguments under `pending`. Data the daemon
/// read from its own record, never the agent's words; the agent's suggestion is `suggested`.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingInputSnapshot(JsonObject);

impl PendingInputSnapshot {
    pub fn as_object(&self) -> &JsonObject {
        &self.0
    }

    /// Where the person can answer it in the app instead.
    pub fn attention(&self) -> &str {
        text_of(&self.0, "attention").unwrap_or_default()
    }

    /// `sha256:` digest of the input's identity and content, checked again when the call is made.
    pub fn fingerprint(&self) -> &str {
        text_of(&self.0, "fingerprint").unwrap_or_default()
    }
}

/// The identity and content that make an input the same input: what a changed or re-asked one differs in.
fn fingerprint_of(snapshot: &JsonObject) -> String {
    let mut identity = JsonObject::new();
    for key in ["inputId", "runId", "stepRunId", "kind", "question", "options"] {
        if let Some(value) = snapshot.get(key) {
            identity.insert(key.to_owned(), value.clone());
        }
    }
    for key in ["form", "live", "revision"] {
        identity.insert(key.to_owned(), snapshot.get(key).cloned().unwrap_or(Json::Null));
    }
    coordinator_digest(&Json::Object(identity))
}

/// A remembered or standing choice, by its id or its label: "always", "for this session", "remember".
fn remembered(text: &str) -> bool {
    regexp!(
        r"(^|[^a-z])(always|remember(ed)?|for[\s_-]*(the[\s_-]*|this[\s_-]*)?session|forever)([^a-z]|$)",
        "i"
    )
    .test(text)
}

/// Whether `value` carries an `always` key at any depth (bounded).
fn carries_always(value: &Json, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    match value {
        Json::Array(items) => items.iter().any(|item| carries_always(item, depth + 1)),
        Json::Object(fields) => fields
            .iter()
            .any(|(key, item)| regexp!("^always$", "i").test(key) || carries_always(item, depth + 1)),
        _ => false,
    }
}

/// Refuses an "always" answer from the arguments as the agent gave them, before they are parsed.
pub fn always_refusal(raw_args: &Json) -> Option<AnswerRefusal> {
    carries_always(raw_args, 0).then(|| AnswerRefusal {
        code: "ALWAYS_REFUSED".to_owned(),
        message: "the coordinator never gives an \"always\" or remembered answer; only a one-time answer, and a standing rule is written in Orrery".to_owned(),
        link: None,
    })
}

/// The run, step and input an answer or a revision names.
struct Named {
    run_id: String,
    step_run_id: String,
    request_id: String,
}

/// The run, step and input an answer or a revision names, from the parsed arguments.
fn named(operation: &str, parsed: &Json) -> Option<Named> {
    let target = if operation == "answer" {
        let decision = get(parsed, "decision")?;
        if text(decision, "lifetime") == Some("live") {
            get(decision, "live")?
        } else {
            decision
        }
    } else {
        path(parsed, &["command", "target"])?
    };
    Some(Named {
        run_id: text(target, "runId")?.to_owned(),
        step_run_id: text(target, "stepRunId")?.to_owned(),
        request_id: text(target, "requestId")?.to_owned(),
    })
}

/// What [`check_answer`] checks.
pub struct CheckAnswer<'a> {
    pub operation: &'a str,
    pub parsed: &'a Json,
    /// This daemon's instance id: a live input is answerable only on the daemon that holds its turn.
    pub instance_id: &'a str,
}

/// Reads the input an answer or revision names from this daemon's own record and checks it may be
/// answered through the coordinator now. Returns the snapshot to store, or why not. `lookup` is
/// `inputs.list` for one run, as the thread's owner (or the approver, at the call).
pub async fn check_answer(
    options: CheckAnswer<'_>,
    lookup: impl AsyncFnOnce(&str) -> Result<Json>,
) -> std::result::Result<PendingInputSnapshot, AnswerRefusal> {
    let CheckAnswer {
        operation,
        parsed,
        instance_id,
    } = options;
    let Some(target) = named(operation, parsed) else {
        return Err(AnswerRefusal {
            code: "PROTOCOL_MESSAGE".to_owned(),
            message: "the answer names no input".to_owned(),
            link: None,
        });
    };
    let link = attention_link(&target.request_id);
    let refuse = |code: &str, message: &str| {
        Err(AnswerRefusal {
            code: code.to_owned(),
            message: message.to_owned(),
            link: Some(link.clone()),
        })
    };
    // Fails closed: a list that does not answer is not a list without a permission ask in it.
    let listed = match lookup(&target.run_id).await {
        Ok(raw) => INPUTS_LIST_RESULT_SCHEMA.safe_parse(&raw).ok(),
        Err(_) => None,
    };
    let Some(inputs) = listed.as_ref().and_then(|list| get(list, "inputs")?.as_array()) else {
        return refuse(
            "INPUT_UNREADABLE",
            "Orrery could not read the input; answer it in Orrery",
        );
    };
    let is_target = |input: &&Json| text(input, "id") == Some(&target.request_id);
    let is_permission = |input: &Json| text(input, "kind") == Some("permission");
    let input = inputs
        .iter()
        .find(|input| is_target(input) && text(input, "runId") == Some(&target.run_id));
    if input.is_some_and(is_permission) || inputs.iter().any(|input| is_target(&input) && is_permission(input)) {
        return refuse(
            "AUTH_FORBIDDEN",
            &format!("the coordinator never answers a permission ask; the person answers it in Orrery, at {link}"),
        );
    }
    let Some(input) = input else {
        return refuse(
            "INPUT_CLOSED",
            "the input is no longer open (answered, withdrawn, or its turn ended); nothing was answered",
        );
    };
    if text(input, "stepRunId") != Some(&target.step_run_id) {
        return refuse(
            "INPUT_CHANGED",
            "the input was asked again by another step attempt; nothing was answered",
        );
    }

    let form = elicitation_of(get(input, "context").and_then(Json::as_object));
    let live = get(input, "live");
    let revision = get(input, "revision");
    let suggested = if operation == "answer" {
        let decision = get(parsed, "decision").unwrap_or(&Json::Null);
        if text(decision, "lifetime") == Some("live") {
            let Some(live) = live else {
                return refuse("INPUT_CHANGED", "the input is a parked gate, not a live question");
            };
            let turn = get(live, "target").unwrap_or(&Json::Null);
            if stable_json(turn) != stable_json(get(decision, "live").unwrap_or(&Json::Null)) {
                return refuse(
                    "INPUT_CHANGED",
                    "the question was asked again in another turn; nothing was answered",
                );
            }
            let state = text(live, "state");
            if text(turn, "instanceId") != Some(instance_id) || state == Some("owner-unavailable") {
                return refuse(
                    "INPUT_NOT_OWNED",
                    "the question's turn is held by another daemon; it is answered only on the daemon that owns it",
                );
            }
            if state != Some("pending") {
                return refuse(
                    "INPUT_CLOSED",
                    "the question's turn has closed; nothing was answered, and it never is late",
                );
            }
        } else if live.is_some() {
            return refuse(
                "INPUT_CHANGED",
                "the input is held by a live turn; it is answered live or not at all",
            );
        }
        let option_id = text(decision, "optionId").unwrap_or_default();
        let reserved = revision
            .and_then(|revision| path(revision, &["capability", "actionId"]))
            .or_else(|| get(input, "revisionActionId"))
            .and_then(Json::as_str);
        if reserved == Some(option_id) {
            return refuse(
                "REVISION_REQUIRED",
                "that option asks for changes; it is chosen with revise_input",
            );
        }
        if form.is_some() {
            // An agent's question: the answer is the form's JSON, checked against the form by the daemon.
            let answer = json::parse(option_id).ok();
            let action = answer.as_ref().and_then(|answer| text(answer, "action"));
            if !matches!(action, Some("accept" | "decline")) {
                return refuse(
                    "NOT_AN_OPTION",
                    "an agent question is answered with {\"action\":\"accept\",...} or {\"action\":\"decline\"}",
                );
            }
            json!({ "by": "coordinator", "optionId": option_id })
        } else {
            let options = get(input, "options").and_then(Json::as_array);
            let option =
                options.and_then(|options| options.iter().find(|option| text(option, "id") == Some(option_id)));
            if options.is_some_and(|options| !options.is_empty()) && option.is_none() {
                return refuse(
                    "NOT_AN_OPTION",
                    "the input does not offer that option; nothing was answered",
                );
            }
            let label = option.and_then(|option| text(option, "label"));
            if remembered(option_id) || label.is_some_and(remembered) {
                return refuse(
                    "ALWAYS_REFUSED",
                    "the coordinator never gives an \"always\" or remembered answer; the person chooses it in Orrery",
                );
            }
            let mut suggested = json!({ "by": "coordinator", "optionId": option_id });
            if let Some(label) = label.filter(|label| *label != option_id) {
                suggested["optionLabel"] = label.into();
            }
            suggested
        }
    } else {
        let command = get(parsed, "command").unwrap_or(&Json::Null);
        let (None, Some(revision)) = (live, revision) else {
            return refuse("INPUT_CHANGED", "the input takes no revision; nothing was submitted");
        };
        let boundary = get(revision, "target").unwrap_or(&Json::Null);
        if stable_json(boundary) != stable_json(get(command, "target").unwrap_or(&Json::Null)) {
            return refuse(
                "INPUT_CHANGED",
                "the input's revision moved since the call was made; read it again and propose anew",
            );
        }
        let action = text(command, "actionId");
        if path(revision, &["capability", "actionId"]).and_then(Json::as_str) != action {
            return refuse(
                "INPUT_CHANGED",
                "the input's revision action is another option; nothing was submitted",
            );
        }
        let takes = path(revision, &["capability", "payload", "kind"]).and_then(Json::as_str);
        if takes != path(command, &["payload", "kind"]).and_then(Json::as_str) {
            return refuse(
                "PROTOCOL_MESSAGE",
                &format!("the revision takes {}", takes.unwrap_or_default()),
            );
        }
        json!({ "by": "coordinator", "revisionActionId": action })
    };

    let field = |key: &str| get(input, key).cloned();
    let mut snapshot = JsonObject::new();
    let mut set = |key: &str, value: Option<Json>| {
        if let Some(value) = value {
            snapshot.insert(key.to_owned(), value);
        }
    };
    set("inputId", field("id"));
    for key in ["runId", "stepRunId", "kind", "question", "options"] {
        set(key, field(key));
    }
    set("form", form.map(|form| json::to_value(&form)));
    set("live", live.and_then(|live| get(live, "target")).cloned());
    set("revision", revision.cloned());
    for key in ["runName", "nodeId", "agent"] {
        set(key, field(key));
    }
    let artifacts = get(input, "artifacts").and_then(Json::as_array).into_iter().flatten();
    set(
        "artifactIds",
        Some(artifacts.filter_map(|artifact| get(artifact, "id").cloned()).collect()),
    );
    set("requestedAt", field("requestedAt"));
    set("attention", Some(link.into()));
    set("suggested", Some(suggested));
    let fingerprint = fingerprint_of(&snapshot);
    snapshot.insert("fingerprint".to_owned(), fingerprint.into());
    Ok(PendingInputSnapshot(snapshot))
}

/// The arguments an answer's action stores: the agent's call and the input's snapshot. Refused when
/// they would not fit an action's arguments; such an input is answered in the app.
pub fn with_snapshot(
    args: &JsonObject,
    snapshot: &PendingInputSnapshot,
) -> std::result::Result<JsonObject, AnswerRefusal> {
    let mut stored = args.clone();
    stored.insert(
        COORDINATOR_PENDING_KEY.to_owned(),
        Json::Object(snapshot.as_object().clone()),
    );
    if string::byte_len(&json::stringify(&stored)) as i64 > COORDINATOR_ACTION_ARGS_MAX {
        let attention = snapshot.attention();
        return Err(AnswerRefusal {
            code: "ANSWER_IN_APP".to_owned(),
            message: format!(
                "the input is too large to show on an approval card; the person answers it in Orrery, at {attention}"
            ),
            link: Some(attention.to_owned()),
        });
    }
    Ok(stored)
}

/// At the call: the input read now must be the input the person approved. `stored` is the snapshot
/// in the approved arguments; it must be whole (its fingerprint matches its own fields) and match the
/// fingerprint of the input as read now.
pub fn same_input(stored: Option<&Json>, now: &PendingInputSnapshot) -> Option<AnswerRefusal> {
    let whole = stored.and_then(Json::as_object).is_some_and(|stored| {
        text_of(stored, "fingerprint")
            .is_some_and(|print| fingerprint_of(stored) == print && print == now.fingerprint())
    });
    (!whole).then(|| AnswerRefusal {
        code: "INPUT_CHANGED".to_owned(),
        message: "the input changed since it was approved; nothing was answered".to_owned(),
        link: Some(now.attention().to_owned()),
    })
}
