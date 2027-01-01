//! The session's Orrery-run MCP servers (#1125): who may call their tools, and the forms they ask a
//! person to fill in (#1135).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, OrreryError, Result, json};
use orrery_contracts::agents::{AboutElicitation, ElicitationAnswer};
use orrery_guards::policy_call::PolicyCall;
use orrery_mcp::mcp_relay::{
    AuthorizeRelayCall, McpRelayCall, McpRelayContext, McpRelayDispatch, McpRelayElicitation,
    McpRelayElicitationResult, McpRelayRequest, RelayElicit,
};
use orrery_model::PermissionDecision;
use orrery_model::elicitation::elicitation_form;
use orrery_model::permission::JudgedAdviceKind;
use orrery_model::{ElicitationField, ElicitationForm};
use serde_json::{Map, Value};

use super::ask::action_of;
use super::{ClaudeSdkPermissionBridge, Held, exact_input};

/// What Claude's ask decided for one MCP tool use, so the relayed call is not asked twice (#1125).
pub(super) struct McpGrant {
    pub turn_id: String,
    pub server: String,
    pub tool: String,
    pub arguments: String,
    /// A person allowed it once; otherwise a rule did.
    pub by_person: bool,
}

/// A listing, which needs only a session that has not ended.
struct Listing {
    session: AbortSignal,
}

#[async_trait(?Send)]
impl McpRelayDispatch for Listing {
    fn dispatch(&self) -> Result<()> {
        if self.session.aborted() {
            return Err(OrreryError::plain("the session ended before the request was sent"));
        }
        Ok(())
    }

    async fn recheck(&self) -> Result<()> {
        self.dispatch()
    }

    fn signal(&self) -> &AbortSignal {
        &self.session
    }
}

/// One tool call, in the live turn it was made in.
struct ToolCall {
    bridge: Rc<ClaudeSdkPermissionBridge>,
    call: PolicyCall,
    tool_use_id: Option<String>,
    turn_id: String,
    turn_signal: AbortSignal,
    request: AbortSignal,
    /// Only a use the hook or Claude's ask placed is held to fewer than every role (#1141 review).
    role: Option<Held>,
    /// Whether a person answered Claude's own ask about this very call; `None` when nobody was asked.
    granted: Option<bool>,
}

impl ToolCall {
    fn refuse<T>(&self, decision: &str, reason: &str) -> Result<T> {
        let decision = format!("mcp:{decision}");
        self.bridge
            .record(&self.call, self.tool_use_id.as_deref(), decision, None);
        Err(OrreryError::plain(reason))
    }

    fn live(&self) -> bool {
        self.bridge.turn_is(&self.turn_id) && !self.bridge.o.session_signal.aborted() && !self.request.aborted()
    }

    async fn decide(&self, stage: &str) -> Result<()> {
        let now = self
            .bridge
            .explain(&self.call, self.role.as_ref(), None)
            .await?
            .decision;
        if now == PermissionDecision::Deny {
            return self.refuse(&format!("{stage}denied"), "Orrery's policy denies it");
        }
        if now == PermissionDecision::Ask && self.granted != Some(true) {
            let reason = "Orrery's policy asks about it, and nobody was asked for this call";
            return self.refuse(&format!("{stage}asks"), reason);
        }
        if !self.live() {
            let reason = "the turn ended before the tool call was sent";
            return self.refuse(&format!("{stage}turn-ended"), reason);
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl McpRelayDispatch for ToolCall {
    fn dispatch(&self) -> Result<()> {
        if self.live() {
            return Ok(());
        }
        self.refuse("dispatch:turn-ended", "the turn ended before the tool call was sent")
    }

    /// At the handoff to the server: the policy as it is now, the same turn.
    async fn recheck(&self) -> Result<()> {
        self.decide("recheck:").await
    }

    fn signal(&self) -> &AbortSignal {
        &self.turn_signal
    }
}

impl ClaudeSdkPermissionBridge {
    pub fn authorize_mcp_callback(self: &Rc<Self>) -> AuthorizeRelayCall {
        let bridge = self.clone();
        Rc::new(move |call, request, context| {
            let bridge = bridge.clone();
            Box::pin(async move { bridge.authorize_mcp(call, request, context).await })
        })
    }

    /// A request to one of the session's Orrery-run MCP servers (#1125), as the relay checks it at
    /// dispatch, with the ACP route's rules: a listing needs a live session; a tool call needs the live
    /// turn and Orrery's policy for `"<server>: <tool>"`, read now and again at the handoff.
    ///
    /// Claude asks Orrery about the tool use first (the hook, then `canUseTool`), so the relay asks
    /// nobody: a call Claude's ask allowed for this tool use, in this turn, with these arguments, stands
    /// as that answer did (a deny since wins; an automatic allow needs the policy still to allow). Any
    /// other call is served only while the policy allows it outright. Each answer is used once.
    pub async fn authorize_mcp(
        self: &Rc<Self>,
        call: McpRelayCall,
        request: AbortSignal,
        context: Option<McpRelayContext>,
    ) -> Result<Rc<dyn McpRelayDispatch>> {
        let session = self.o.session_signal.clone();
        if session.aborted() {
            return Err(OrreryError::plain("the session has ended"));
        }
        let McpRelayRequest::ToolsCall { tool, arguments } = call.request else {
            return Ok(Rc::new(Listing { session }));
        };
        let described = self.describe(&format!("mcp__{}__{tool}", call.server), arguments.as_ref())?;
        let tool_use_id = context.and_then(|context| context.tool_use_id);
        let Some(turn) = self.live_turn() else {
            self.record(&described, tool_use_id.as_deref(), "mcp:no-turn", None);
            return Err(OrreryError::plain("no live turn: Orrery relays tool calls only in one"));
        };
        let grant = tool_use_id
            .as_ref()
            .and_then(|id| self.mcp_grants.borrow_mut().remove(id))
            .filter(|grant| {
                grant.turn_id == turn.id
                    && grant.server == call.server
                    && grant.tool == tool
                    && grant.arguments == exact_input(arguments.as_ref())
            });
        let call = ToolCall {
            bridge: self.clone(),
            call: described,
            role: self.bound_roles(tool_use_id.as_deref()),
            tool_use_id,
            turn_id: turn.id,
            turn_signal: turn.signal,
            request,
            granted: grant.map(|grant| grant.by_person),
        };
        call.decide("").await?;
        let decision = if call.granted == Some(true) {
            "mcp:ask:allow_once"
        } else {
            "mcp:allow"
        };
        self.record(&call.call, call.tool_use_id.as_deref(), decision, None);
        Ok(Rc::new(call))
    }

    pub fn elicit_mcp_callback(self: &Rc<Self>) -> RelayElicit {
        let bridge = self.clone();
        Rc::new(move |request, signal, context| {
            let bridge = bridge.clone();
            Box::pin(async move { bridge.elicit_mcp(&request, &signal, context).await })
        })
    }

    /// A form an Orrery-run MCP server asks a person to fill in during one of Claude's tool calls
    /// (#1135), put to a person as an agent's form is on the ACP route (#1133): Orrery's checked subset
    /// of the server's schema, in this live turn only, answered only by a person. A form Orrery cannot
    /// show whole is declined, nobody asked; no answer, or a turn that ended, is a cancel. The server
    /// gets the person's answer, checked against the form, and nothing else.
    pub async fn elicit_mcp(
        self: &Rc<Self>,
        request: &McpRelayElicitation,
        signal: &AbortSignal,
        context: Option<McpRelayContext>,
    ) -> Result<McpRelayElicitationResult> {
        let server = &request.server;
        let title = format!("{server}: form");
        let tool_call_id = context
            .and_then(|context| context.tool_use_id)
            .filter(|id| !id.is_empty());
        let answered = |decision: &str, result| {
            self.note(
                tool_call_id.as_deref(),
                &title,
                format!("mcp-question:{decision}"),
                None,
            );
            Ok(result)
        };
        let Some(turn) = self.live_turn().filter(|_| !signal.aborted()) else {
            return answered("no-turn", McpRelayElicitationResult::Cancel);
        };
        let Some(ask) = &self.o.ask_elicitation else {
            return answered("no-answerer", McpRelayElicitationResult::Cancel);
        };
        // Whose form it is, in Orrery's words, ahead of what the server wrote; checked as shown, so a
        // message that no longer fits whole with it is declined rather than cut.
        let message = format!("{server} asks: {}", request.message);
        let form = match elicitation_form(&message, request.requested_schema.as_ref()) {
            Ok(form) => form,
            Err(reason) => {
                let fields = json!({ "server": server, "reason": reason });
                self.o.logger.debug("MCP server's form not shown", fields);
                return answered("refused", McpRelayElicitationResult::Decline);
            }
        };
        // The judge's advice on this form (#1152), shown on it: the person still fills it in or not.
        let mut judged = None;
        if let Some(judge) = self.judge_of(&self.o.judge_kinds.elicitation) {
            let title = format!("A form from MCP server {server}");
            let policy = self.current_policy().await?;
            let evidence = form_evidence(request, &form);
            judged = judge
                .advise(&policy, JudgedAdviceKind::Elicitations, &title, evidence, signal)
                .await;
        }
        if judged.is_some() {
            let decision = "mcp-question:judged:advisory";
            self.note(tool_call_id.as_deref(), &title, decision, None);
        }
        let asking = self.asking(&turn, signal);
        let about = AboutElicitation {
            tool_call_id: tool_call_id.clone(),
            judged,
        };
        let answer = match ask(form, self.invocation(&asking), about).await {
            Ok(answer) => answer,
            Err(error) => {
                self.ask_failed(&asking, &error);
                return answered("failed", McpRelayElicitationResult::Cancel);
            }
        };
        let Some(answer) = answer.filter(|_| (asking.live)()) else {
            return answered("unanswered", McpRelayElicitationResult::Cancel);
        };
        let decision = action_of(&answer);
        let result = match answer {
            ElicitationAnswer::Accept { content } => McpRelayElicitationResult::Accept {
                content: content.into_iter().collect(),
            },
            ElicitationAnswer::Decline => McpRelayElicitationResult::Decline,
        };
        answered(decision, result)
    }
}

/// A server's form, as the judge is shown it: what it asks for, and none of what it would be given.
fn form_evidence(request: &McpRelayElicitation, form: &ElicitationForm) -> Map<String, Value> {
    let fields = form.fields.iter().map(|field| {
        let mut shown = Map::from_iter([("key".to_owned(), Value::from(field.key()))]);
        if let Some(title) = field.title().filter(|title| !title.is_empty()) {
            shown.insert("title".to_owned(), title.into());
        }
        shown.insert("kind".to_owned(), field.kind().into());
        if let ElicitationField::Text(text) = field
            && let Some(format) = text.format
        {
            shown.insert("format".to_owned(), format.as_str().into());
        }
        Value::Object(shown)
    });
    Map::from_iter([
        ("server".to_owned(), request.server.as_str().into()),
        ("message".to_owned(), request.message.as_str().into()),
        ("fields".to_owned(), fields.collect()),
    ])
}
