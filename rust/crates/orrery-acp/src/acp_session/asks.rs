//! What the agent sends its client: the updates it reports, and the requests it makes of Orrery.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result, json};
use orrery_contracts::acp::{
    CreateElicitationRequest, CreateElicitationResponse, PermissionOptionKind, RequestError, RequestPermissionRequest,
    RequestPermissionResponse, SessionNotification, SessionUpdate, ToolCallUpdate, methods,
};
use orrery_contracts::agents::{
    AboutElicitation, AskElicitation, PermissionInfo, SessionUpdateEvent, normalize_config_option, summarize_update,
};
use orrery_guards::memory_tool_names::ORRERY_MEMORY_SERVER;
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_guards::permissions::{PermissionContext, resolve_permission};
use orrery_mcp::McpMessageParams;
use orrery_model::PermissionDecision;
use orrery_model::elicitation::{ElicitationAnswer, elicitation_form};
use serde_json::Value;

use super::state::Shared;
use crate::sdk::connection::Client;
use crate::sdk::schemas;

/// Whether a permission ask is for a tool of Orrery's own `server` (#1398, #1401) that is one `offered`
/// to the session: kind `other`, titled `<server>: <tool>` as the Claude ACP adapter titles an MCP tool,
/// and named `mcp__<server>__<tool>` in the adapter's Claude Code metadata. Its title, then. Anything
/// else, including a command or a file that happens to carry such a title, is not.
pub fn offered_tool_ask<'a>(call: &'a ToolCallUpdate, offered: &HashSet<String>, server: &str) -> Option<&'a str> {
    if call.kind() != Some("other") {
        return None;
    }
    let title = call.title()?;
    let tool = title.strip_prefix(server)?.strip_prefix(": ")?;
    if !offered.contains(tool) {
        return None;
    }
    let named = call.meta()?.get("claudeCode")?.get("toolName")?.as_str()?;
    (named == format!("mcp__{server}__{tool}")).then_some(title)
}

/// The session as the agent's client.
pub(super) struct SessionClient(pub Rc<Shared>);

#[async_trait(?Send)]
impl Client for SessionClient {
    fn session_update(&self, notification: SessionNotification) {
        let session = &self.0;
        // Before the agent has named the session, what it says can only be about this one.
        let another = |ours: &String| *ours != notification.session_id;
        if session.acp_session_id.borrow().as_ref().is_some_and(another) {
            return;
        }
        if let SessionUpdate::ConfigOptionUpdate(update) = &notification.update {
            *session.config_options.borrow_mut() = update.config_options.iter().map(normalize_config_option).collect();
        }
        let event = SessionUpdateEvent {
            session_id: notification.session_id,
            summary: summarize_update(&notification.update),
            raw: notification.update,
            at: session.clock.now(),
        };
        let listeners = session.listeners.borrow().clone();
        listeners.emit(&event);
    }

    async fn answer(&self, method: &str, params: Option<Value>, signal: AbortSignal) -> Result<Value> {
        let session = &self.0;
        match method {
            methods::client::SESSION_REQUEST_PERMISSION => {
                let answer = session.permission_ask(schemas::request_permission(params)?).await?;
                Ok(orrery_js::json::to_value(&answer))
            }
            methods::client::FS_READ_TEXT_FILE => session.read_text_file(schemas::read_text_file(params)?).await,
            methods::client::FS_WRITE_TEXT_FILE => session.write_text_file(schemas::write_text_file(params)?).await,
            // Only where the session relays servers, and only where it advertised form elicitation.
            methods::MCP_MESSAGE if let Some(relay) = session.running.get().and_then(|r| r.relay.clone()) => {
                let message = McpMessageParams::read(&params.unwrap_or_default())?;
                Ok(relay.handle_request(message, signal).await?)
            }
            methods::client::ELICITATION_CREATE if let Some(ask) = &session.options.ask_elicitation => {
                let question = schemas::create_elicitation(params)?;
                let answer = session.question(ask, question, signal).await?;
                Ok(orrery_js::json::to_value(&answer))
            }
            _ => Err(RequestError::method_not_found(method).into()),
        }
    }
}

impl Shared {
    /// The agent's own ask before it uses one of its tools.
    async fn permission_ask(self: &Rc<Self>, request: RequestPermissionRequest) -> Result<RequestPermissionResponse> {
        // Nothing is asked of anybody for a session that has not been admitted.
        if !self.admitted.clone().await {
            return Ok(RequestPermissionResponse::cancelled());
        }
        // A session id alone is insufficient: asks outside this exact live prompt are stale.
        let Some(turn) = self.live_turn().filter(|_| request.session_id == self.acp_id()) else {
            return Ok(RequestPermissionResponse::cancelled());
        };
        let call = request.tool_call.clone();
        let decided = |title: &str, decision: String, rule| {
            if let Some(on_permission) = &self.options.on_permission {
                on_permission(PermissionInfo {
                    tool_call_id: Some(call.tool_call_id().to_owned()).filter(|id| !id.is_empty()),
                    title: title.to_owned(),
                    decision,
                    rule,
                    subagent: None,
                });
            }
        };
        // Claude Code asks for an MCP tool before it calls it, and so for Orrery's own memory tools:
        // allowed without a person where only the policy's default would decide, as at the relay that
        // serves the call and decides it again. Only a tool this session was offered, named exactly as
        // Claude Code names it.
        let peers = self
            .served_local
            .borrow()
            .iter()
            .any(|name| name == ORRERY_PEERS_SERVER);
        let own = offered_tool_ask(&call, &self.memory_tools, ORRERY_MEMORY_SERVER)
            .map(|title| (title, "allow:orrery-memory"))
            .or_else(|| {
                let title = offered_tool_ask(&call, &self.peer_tools, ORRERY_PEERS_SERVER).filter(|_| peers)?;
                Some((title, "allow:orrery-peers"))
            });
        let once = request
            .options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowOnce);
        // A rule that asks or denies is answered below, as for any tool.
        if let (Some((title, decision)), Some(once)) = (own, once)
            && self.memory_tool_decision(title, call.raw_input()).await? == PermissionDecision::Allow
        {
            decided(title, decision.to_owned(), None);
            return Ok(RequestPermissionResponse::selected(once.option_id.clone()));
        }
        let invocation = self.invocation(&turn, turn.signal());
        let ask = PermissionContext {
            signal: Some(invocation.signal.clone()),
            ask: self.ask_through(&turn, &invocation, None),
            // Rules Orrery writes are workspace-relative, so that a grant made in one git worktree still
            // fires in the next one; without the workspace to resolve them against, none of them could ever
            // match the absolute paths an agent reports (ADR 0009). Orrery's own files go ahead of every
            // rule, so no policy can open them (C4-01).
            scope: Some(self.scope.clone()),
            judged: self.judged.clone(),
            tool_hooks: self.options.tool_hooks.clone(),
            ..PermissionContext::new(request)
        };
        let resolved = resolve_permission(&self.policies.now().await?, &ask).await?;
        decided(
            call.title().unwrap_or_default(),
            resolved.decision.clone(),
            resolved.rule,
        );
        let mut fields = json!({ "decision": resolved.decision });
        if let Some(title) = call.title() {
            fields["title"] = title.into();
        }
        self.logger.debug("permission", fields);
        Ok(resolved.response)
    }

    /// An agent's question (#1133, #1169).
    async fn question(
        self: &Rc<Self>,
        ask: &AskElicitation,
        question: CreateElicitationRequest,
        withdrawn: AbortSignal,
    ) -> Result<CreateElicitationResponse> {
        // Nothing is asked of anybody for a session that has not been admitted.
        if !self.admitted.clone().await {
            return Ok(CreateElicitationResponse::Cancel);
        }
        // Only this session's live prompt may ask; a request-scoped or stale question is not one.
        let ours = question.session_id() == Some(self.acp_id().as_str());
        let Some(turn) = self.live_turn().filter(|_| ours) else {
            return Ok(CreateElicitationResponse::Cancel);
        };
        let declined = |fields| {
            self.logger.debug("elicitation declined", fields);
            Ok(CreateElicitationResponse::Decline)
        };
        // URL elicitation is not advertised: a page Orrery would send a person to is not shown.
        let schema = question.requested_schema();
        if question.mode() != "form" || schema.is_none() {
            return declined(json!({ "mode": question.mode(), "reason": "not a form" }));
        }
        let form = match elicitation_form(question.message(), schema) {
            Ok(form) => form,
            Err(refused) => return declined(json!({ "reason": refused })),
        };
        // The agent withdrawing its question ($/cancel_request) retires the ask with the turn.
        let invocation = self.invocation(&turn, AbortSignal::any([&turn.signal(), &withdrawn]));
        let about = AboutElicitation {
            tool_call_id: question.tool_call_id().map(str::to_owned),
            judged: None,
        };
        let answer = ask(form, invocation.clone(), about).await;
        let retired = !self.is_active(&turn) || invocation.signal.aborted();
        let answer = match answer {
            Ok(Some(answer)) if !retired => answer,
            Err(error) if !retired => {
                turn.fail(error.clone());
                self.request_cancel("question callback failed");
                return Err(error);
            }
            // As for a permission ask: a late failure of a retired question fails nothing.
            Ok(_) | Err(_) => return Ok(CreateElicitationResponse::Cancel),
        };
        let (action, answer) = match answer {
            ElicitationAnswer::Decline => ("decline", CreateElicitationResponse::Decline),
            ElicitationAnswer::Accept { content } => {
                let content = Some(content.into_iter().collect());
                ("accept", CreateElicitationResponse::Accept { content })
            }
        };
        self.logger.debug("elicitation answered", json!({ "action": action }));
        Ok(answer)
    }
}
