//! How a call and the receipt of an approved one name what they are about: a linked daemon (#1899), a
//! workflow draft (#1891), or the action itself.

use orrery_base::{Json, JsonObject, json};
use orrery_js::regexp;
use orrery_model::RUN_ONE_OFF_WORKFLOW_TOOL;
use orrery_protocol::{OPERATOR_TOOLS, OperatorTarget};
use orrery_schema::Parse;

use crate::answers::agent_args;
use crate::one_off::agent_one_off_args;
use crate::publish::agent_publish_args;
use crate::value::{text_of, without};
use crate::views::{PROPOSE_UI_VIEW_TOOL, agent_view_args};

/// The receipt an approved create or open answers with when it made or opened the approver's own draft.
pub fn draft_receipt(workflow_id: &str, created_at: &str) -> String {
    format!("workflow-draft:{workflow_id}@{created_at}")
}

/// The draft a [`draft_receipt`] names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedDraft {
    pub workflow_id: String,
    pub created_at: String,
}

/// The draft a [`draft_receipt`] names, or `None` for any other receipt.
pub fn parse_draft_receipt(receipt: Option<&str>) -> Option<NamedDraft> {
    let named = regexp!(r"^workflow-draft:([a-z0-9][a-z0-9-]{0,127})@(\S{1,64})$").exec(receipt?)?;
    Some(NamedDraft {
        workflow_id: named.get(1)?.to_owned(),
        created_at: named.get(2)?.to_owned(),
    })
}

/// The idempotency key an action's call is made under: derived from the action id, never the agent's.
pub fn coordinator_idempotency_key(action_id: &str) -> String {
    format!("coordinator:{action_id}")
}

/// The key of a first-use approval's arguments (#1899): the call it was asked in place of, stored with
/// the store that daemon's discovery named, `{ target }`, and when the thread had approved another
/// store there before, that one as `replaces`. The model never sends it (the tool schemas are strict);
/// its presence is what makes an action a first use rather than the call itself.
pub const COORDINATOR_FIRST_USE_KEY: &str = "firstUse";

/// Whether an action's stored arguments are a first-use approval of a linked daemon (#1899).
pub fn is_first_use(args: Option<&JsonObject>) -> bool {
    args.is_some_and(|args| args.contains_key(COORDINATOR_FIRST_USE_KEY)) && routed_daemon_of(args).is_some()
}

/// The tools that take `daemon: "all"` (#1899).
pub const COORDINATOR_FAN_OUT_TOOLS: &[&str] = &["list_runs", "list_approvals"];

/// `daemon` for this one.
pub const HERE: &str = "here";

/// The receipt of an executed first-use approval: the daemon and the store it verified there.
pub fn link_receipt(daemon: &str, target: &OperatorTarget) -> String {
    format!("linked-daemon:{daemon}@{}/{}", target.workspace_id, target.instance_id)
}

/// The daemon and store a [`link_receipt`] names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedLink {
    pub daemon: String,
    pub target: OperatorTarget,
}

/// The daemon and store a [`link_receipt`] names, or `None` for any other receipt.
pub fn parse_link_receipt(receipt: Option<&str>) -> Option<NamedLink> {
    let named = regexp!(r"^linked-daemon:([^@\s]{1,256})@([0-9a-f-]{36})\/([0-9a-f-]{36})$").exec(receipt?)?;
    let mut target = JsonObject::new();
    target.insert("workspaceId".to_owned(), named.get(2)?.into());
    target.insert("instanceId".to_owned(), named.get(3)?.into());
    Some(NamedLink {
        daemon: named.get(1)?.to_owned(),
        target: OperatorTarget::parse(&Json::Object(target)).ok()?,
    })
}

/// The linked daemon an action's stored arguments name, or `None` for this one.
pub fn routed_daemon_of(args: Option<&JsonObject>) -> Option<&str> {
    text_of(args?, "daemon").filter(|daemon| *daemon != HERE && *daemon != "all")
}

/// The call an action was proposed for, as the agent made it.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentCall {
    pub tool: String,
    pub args: Option<JsonObject>,
}

/// The call an action was proposed for, as the agent made it (the journal's `tool.called`): for a
/// first-use approval, without the store it names; for a routed change, without the target the daemon
/// stored; for an answer, without the input's snapshot; for a publish, without the review; for a view
/// proposal, without the daemon's reading of it (#1974); for a one-off workflow, without what the
/// daemon checked (#2445).
pub fn action_call(tool: &str, args: Option<&JsonObject>) -> AgentCall {
    let args = args.map(|args| {
        if is_first_use(Some(args)) {
            return without(args, COORDINATOR_FIRST_USE_KEY);
        }
        if tool == "publish_workflow_draft" {
            return agent_publish_args(args);
        }
        if tool == PROPOSE_UI_VIEW_TOOL {
            return agent_view_args(args);
        }
        if tool == RUN_ONE_OFF_WORKFLOW_TOOL {
            return agent_one_off_args(args);
        }
        let agent = agent_args(args);
        if routed_daemon_of(Some(&agent)).is_some() {
            without(&agent, "target")
        } else {
            agent
        }
    });
    AgentCall {
        tool: tool.to_owned(),
        args,
    }
}

/// The method a first use names: the tool's own, when the registry has it.
pub(super) fn first_use_method(name: &str) -> &str {
    OPERATOR_TOOLS
        .iter()
        .find(|tool| tool.name == name)
        .map_or(name, |tool| tool.method())
}

/// The `daemon` a call names and the rest of its arguments; `None` when it names none.
pub(super) fn split_daemon(args: &Json) -> Option<(&Json, JsonObject)> {
    let args = args.as_object()?;
    Some((args.get("daemon")?, without(args, "daemon")))
}

/// What stands under [`COORDINATOR_FIRST_USE_KEY`].
pub(super) fn first_use(target: &OperatorTarget, replaces: Option<&OperatorTarget>) -> Json {
    match replaces {
        Some(replaces) => json!({ "target": target, "replaces": replaces }),
        None => json!({ "target": target }),
    }
}
