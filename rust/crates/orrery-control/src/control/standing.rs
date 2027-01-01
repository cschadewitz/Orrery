//! The standing permission an "always" answer saves.

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, iso_from_ms, json};
use orrery_contracts::acp::ToolCallUpdate;
use orrery_guards::permissions::{AlwaysDecision, RecordAlwaysOptions, SidecarLock};
use orrery_guards::policy_call::policy_call_from_acp_tool_call;
use orrery_guards::standing_preview::{chosen_standing_rules, standing_rule_preview};
use orrery_model::{HumanInputRequest, HumanInputRequestKind, RunState};
use orrery_protocol::{AlwaysDecisionDecision, InputsAnswerParams, StandingRulePreview};
use orrery_reads::agent_sessions_by_step;

use super::Inner;

impl Inner {
    /// The rule to write, without touching the sidecar: it is written only once the exact gate has
    /// taken the answer.
    pub(super) async fn prepare_always(
        &self,
        params: &InputsAnswerParams,
        request: &HumanInputRequest,
        state: &RunState,
    ) -> Result<RecordAlwaysOptions> {
        let id = &params.request_id;
        let unsupported = |message: String| {
            OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "requestId": id }))
        };
        let Some(file) = self.permissions_file.as_ref().filter(|file| !file.is_empty()) else {
            return Err(unsupported(
                "this daemon serves no workspace configuration: there is nowhere to record a standing permission"
                    .to_owned(),
            ));
        };
        if request.kind != HumanInputRequestKind::Permission {
            let kind = request.kind;
            return Err(unsupported(format!("'{id}' is a {kind}, not a permission ask"))
                .with_details(json!({ "requestId": id, "kind": kind })));
        }
        let Some(always) = &params.always else {
            return Err(unsupported(format!("'{id}' was not answered for always")));
        };
        // The one-time answer has to go the same way as the standing one (#160): an "always deny"
        // sent with an allow option would let this call through. Options recorded before they
        // carried the mark cannot be checked.
        let allow = always.decision == AlwaysDecisionDecision::Allow;
        let chosen = request.options.iter().find(|option| option.id == params.option_id);
        let rejects = chosen.is_some_and(|option| option.destructive == Some(true));
        let marked = request.options.iter().any(|option| option.destructive == Some(true));
        if if allow { rejects } else { marked && !rejects } {
            let (decision, option) = (always.decision, &params.option_id);
            let kind = if allow { "an allow" } else { "a deny" };
            return Err(unsupported(format!(
                "an \"always {decision}\" must answer with {kind} option; '{option}' goes the other way"
            ))
            .with_details(json!({ "requestId": id, "optionId": option })));
        }
        let tool_call = match request.context.get("toolCall") {
            Some(Json::Object(call)) => call.clone(),
            // A list is an object to JavaScript, with none of a call's fields.
            Some(Json::Array(_)) => JsonObject::new(),
            _ => {
                return Err(unsupported(format!(
                    "'{id}' recorded no tool call: there is nothing to derive a rule from"
                )));
            }
        };
        // The preview `inputs.list` showed is derived again from the same recorded call, workspace
        // and agent (#702). A different rule now is refused before anything is answered, so the
        // person reviews again.
        let agent_id = self.agent_for_step(&request.run_id, &request.step_run_id).await?;
        let preview = standing_rule_preview(request, &state.run.workspace.cwd, &agent_id, always.decision);
        let rules = match &preview {
            Some(StandingRulePreview::Rules(rules)) => rules,
            Some(StandingRulePreview::Refused(refused)) => {
                let detail = &refused.refused.detail;
                return Err(unsupported(format!(
                    "no standing rule can be saved for '{id}': {detail}; answer it once instead"
                )));
            }
            None => {
                return Err(unsupported(format!(
                    "no standing rule can be saved for '{id}'; answer it once instead"
                )));
            }
        };
        let Some(preview_ref) = &always.preview_ref else {
            return Err(unsupported(
                "an always answer must name the standing rule preview it saves (protocol 2.8); review the rule and \
                 answer again"
                    .to_owned(),
            ));
        };
        let Some(saved) = chosen_standing_rules(rules, preview_ref) else {
            return Err(OrreryError::new(
                ErrorCode::ConfigStale,
                "the standing rule changed since it was shown; review it again",
            )
            .with_details(json!({ "requestId": id, "previewRef": preview_ref })));
        };
        // A lifetime counts from now on the daemon's own clock (#702), and one instant stamps both
        // the rule and its end.
        let now = self.clock.now();
        Ok(RecordAlwaysOptions {
            file: file.clone(),
            agent_id,
            request: policy_call_from_acp_tool_call(&ToolCallUpdate(tool_call)),
            decision: if allow {
                AlwaysDecision::Allow
            } else {
                AlwaysDecision::Deny
            },
            workspace_cwd: Some(state.run.workspace.cwd.clone()),
            expires_at: always.duration_ms.map(|duration| iso_from_ms(now + duration)),
            // A wider rule the person picked is written as shown; the exact one is derived again.
            rules: saved.broader.then_some(saved.rules),
            now: always.duration_ms.map(|_| now),
            lock: SidecarLock::default(),
        })
    }

    /// Which agent asked. A permission ask reaches a person only through a live session, so its step
    /// always has one.
    async fn agent_for_step(&self, run_id: &str, step_run_id: &str) -> Result<String> {
        let sessions = agent_sessions_by_step(&*self.orc, run_id).await?;
        let session = sessions.get(step_run_id).ok_or_else(|| {
            let message = format!("no agent session recorded for step {step_run_id}");
            OrreryError::new(ErrorCode::AgentNotFound, message)
                .with_details(json!({ "runId": run_id, "stepRunId": step_run_id }))
        })?;
        Ok(session.agent_id.clone())
    }
}
