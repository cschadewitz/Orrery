//! Node executors that plugins registered. A step's work is one call to the plugin host, and what the
//! plugin asks of its step meanwhile comes back as calls that [`StepCalls`] answers.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_core::workflow::{NodeIssue, NodeValidation};
use orrery_js::json::to_value;
use orrery_model::{NodeDef, StepResult};
use orrery_run::human_input::HumanInputPending;
use orrery_run::step::{NodeExecutor, StepContext, StepEffect, StepError, StepOutcome};
use orrery_schema::Parse;
use serde::Deserialize;

use super::client::PluginHost;
use super::registered::RegisteredExecutor;
use super::step_calls::StepCalls;

/// An executor that lives in the plugin host.
pub struct PluginExecutor {
    host: PluginHost,
    registered: RegisteredExecutor,
    steps: StepCalls,
}

impl PluginExecutor {
    #[expect(clippy::new_ret_no_self, reason = "whoever registers it needs a `NodeExecutor`")]
    pub fn new(host: &PluginHost, registered: &RegisteredExecutor, steps: &StepCalls) -> Rc<dyn NodeExecutor> {
        Rc::new(PluginExecutor {
            host: host.clone(),
            registered: registered.clone(),
            steps: steps.clone(),
        })
    }
}

#[async_trait(?Send)]
impl NodeExecutor for PluginExecutor {
    fn node_type(&self) -> &str {
        &self.registered.node_type
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let signal = ctx.signal().clone();
        // A call does not pass on an abort from before it.
        signal.check()?;
        let step = self.steps.begin(ctx);
        let params = json!({ "executor": self.registered.executor, "step": step.view() });
        let answer = self.host.call("executor.execute", params, Some(&signal)).await;
        drop(step);
        match answer {
            Ok(outcome) => Ok(read_outcome(self.node_type(), outcome)),
            Err(error) => Err(still_pending(error)),
        }
    }

    /// In the TypeScript an error that `validate` throws ends the validation. Here it is an error of the
    /// node, which refuses the workflow too.
    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        if !self.registered.validates {
            return None;
        }
        let params = json!({ "executor": self.registered.executor, "node": to_value(node) });
        match self.host.call_sync("executor.validate", params) {
            Ok(None | Some(Json::Null)) => None,
            Ok(Some(found)) => Some(read_validation(&found).unwrap_or_else(|| {
                let node_type = self.node_type();
                refused(format!(
                    "the executor of '{node_type}' did not answer 'validate' with lists of issues"
                ))
            })),
            Err(error) => Some(refused(error.message().to_owned())),
        }
    }
}

fn refused(message: String) -> NodeValidation {
    NodeValidation {
        errors: vec![NodeIssue { path: None, message }],
        warnings: Vec::new(),
    }
}

fn read_validation(found: &Json) -> Option<NodeValidation> {
    let issues = |name: &str| match found.get(name) {
        None | Some(Json::Null) => Some(Vec::new()),
        Some(issues) => issues.as_array()?.iter().map(read_issue).collect(),
    };
    Some(NodeValidation {
        errors: issues("errors")?,
        warnings: issues("warnings")?,
    })
}

fn read_issue(issue: &Json) -> Option<NodeIssue> {
    let path = match issue.get("path") {
        None | Some(Json::Null) => None,
        Some(path) => Some(path.as_str()?.to_owned()),
    };
    let message = issue.get("message")?.as_str()?.to_owned();
    Some(NodeIssue { path, message })
}

/// An error keeps its code on its way through the host, but not what is attached to it, which is what
/// parks the run. A plugin that wraps a gate, or asks a person itself, passes such an error on.
fn still_pending(error: OrreryError) -> OrreryError {
    if !error.is(ErrorCode::HumanInputPending) {
        return error;
    }
    let detail = |name: &str| error.detail(name).and_then(Json::as_str).unwrap_or_default().to_owned();
    let said = error.message();
    let pending = HumanInputPending {
        request_id: detail("requestId"),
        step_run_id: detail("stepRunId"),
        question: said.strip_prefix("waiting for a human: ").unwrap_or(said).to_owned(),
    };
    error.attach(pending)
}

/// What the interpreter makes of the plugin's answer. As in the TypeScript, whatever is neither `paused`
/// nor `failed` counts as completed, and an answer that then has no result, or one without its list of
/// artifacts, fails the run: here the step fails and is not tried again.
fn read_outcome(node_type: &str, outcome: Option<Json>) -> StepOutcome {
    let outcome = outcome.unwrap_or_default();
    let read = match outcome.get("kind").and_then(Json::as_str) {
        Some("paused") => Some(read_paused(&outcome)),
        Some("failed") => read_failed(&outcome),
        _ => {
            let listed = |result: &&Json| result.get("artifactIds").is_some();
            let result = outcome.get("result").filter(listed);
            let result = result.and_then(|result| StepResult::parse(result).ok());
            result.map(StepOutcome::completed)
        }
    };
    read.unwrap_or_else(|| {
        let message = format!("the executor of '{node_type}' did not answer with a step outcome");
        StepOutcome::failed(ErrorCode::Internal, message)
    })
}

fn read_paused(outcome: &Json) -> StepOutcome {
    let reason = outcome.get("reason").and_then(Json::as_str).unwrap_or_default();
    StepOutcome::Paused {
        reason: reason.to_owned(),
        details: details_of(outcome),
    }
}

#[derive(Deserialize)]
struct Failure {
    code: String,
    message: String,
}

fn read_failed(outcome: &Json) -> Option<StepOutcome> {
    let error = outcome.get("error")?;
    let Failure { code, message } = orrery_js::json::from_value(error.clone()).ok()?;
    Some(StepOutcome::Failed {
        error: StepError {
            code: code.as_str().into(),
            message,
            details: details_of(error),
        },
        retryable: outcome.get("retryable") != Some(&Json::Bool(false)),
        effect: match outcome.get("effect").and_then(Json::as_str) {
            Some("none") => Some(StepEffect::None),
            Some("repeatable") => Some(StepEffect::Repeatable),
            _ => None,
        },
    })
}

fn details_of(value: &Json) -> Option<JsonObject> {
    value.get("details").and_then(Json::as_object).cloned()
}

/// An outcome of one of the daemon's own executors, for the plugin that asked for it.
pub(super) fn write_outcome(outcome: StepOutcome) -> Json {
    match outcome {
        StepOutcome::Completed { result } => json!({ "kind": "completed", "result": to_value(&result) }),
        StepOutcome::Failed {
            error,
            retryable,
            effect,
        } => {
            let mut described = json!({ "code": error.code.as_str(), "message": error.message });
            if let Some(details) = error.details {
                described["details"] = details.into();
            }
            let mut written = json!({ "kind": "failed", "error": described, "retryable": retryable });
            match effect {
                Some(StepEffect::None) => written["effect"] = "none".into(),
                Some(StepEffect::Repeatable) => written["effect"] = "repeatable".into(),
                None => {}
            }
            written
        }
        StepOutcome::Paused { reason, details } => {
            let mut written = json!({ "kind": "paused", "reason": reason });
            if let Some(details) = details {
                written["details"] = details.into();
            }
            written
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An outcome as it comes back when a plugin passes it on.
    fn passed_on(outcome: Json) -> Json {
        write_outcome(read_outcome("custom:x", Some(outcome)))
    }

    #[test]
    fn outcomes_are_read_and_written_with_all_they_say() {
        for outcome in [
            json!({ "kind": "completed", "result": { "choice": "a", "artifactIds": ["art_1"], "data": { "n": 1 } } }),
            json!({ "kind": "completed", "result": { "outcome": "success", "message": "done", "artifactIds": [], "data": {} } }),
            json!({ "kind": "failed", "error": { "code": "MINE", "message": "no", "details": { "a": 1 } }, "retryable": false, "effect": "none" }),
            json!({ "kind": "failed", "error": { "code": "INTERNAL", "message": "no" }, "retryable": true, "effect": "repeatable" }),
            json!({ "kind": "paused", "reason": "later", "details": { "requestId": "hin_1" } }),
        ] {
            assert_eq!(passed_on(outcome.clone()), outcome);
        }
    }

    #[test]
    fn what_a_plugin_leaves_out_means_what_it_means_in_the_typescript() {
        let whole = json!({ "kind": "completed", "result": { "artifactIds": [], "data": {} } });
        assert_eq!(
            passed_on(json!({ "kind": "completed", "result": { "artifactIds": [] } })),
            whole
        );
        assert_eq!(passed_on(json!({ "result": { "artifactIds": [] } })), whole);
        let failed = json!({ "kind": "failed", "error": { "code": "A", "message": "b" } });
        assert_eq!(passed_on(failed)["retryable"], true);
        assert_eq!(passed_on(json!({ "kind": "paused" }))["reason"], "");
    }

    #[test]
    fn an_answer_that_is_no_outcome_fails_the_step_for_good() {
        let nonsense = [
            json!(null),
            json!("done"),
            json!({ "kind": "completed" }),
            json!({ "kind": "completed", "result": { "data": { "fine": true } } }),
            json!({ "kind": "completed", "result": { "artifactIds": "none", "data": {} } }),
            json!({ "kind": "completed", "result": { "artifactIds": [], "data": null } }),
            json!({ "kind": "completed", "result": { "artifactIds": [], "data": "text" } }),
            json!({ "kind": "completed", "result": { "artifactIds": [], "data": {}, "outcome": "maybe" } }),
            json!({ "kind": "completed", "result": { "artifactIds": [], "data": {}, "choice": 5 } }),
            json!({ "kind": "failed" }),
            json!({ "kind": "failed", "error": "broken" }),
        ];
        for outcome in nonsense {
            assert_eq!(
                passed_on(outcome),
                json!({
                    "kind": "failed", "retryable": false,
                    "error": { "code": "INTERNAL", "message": "the executor of 'custom:x' did not answer with a step outcome" },
                })
            );
        }
    }

    #[test]
    fn a_question_still_open_parks_the_run_after_a_trip_through_the_host() {
        let error = OrreryError::new(ErrorCode::HumanInputPending, "waiting for a human: Ship it?")
            .with_details(json!({ "requestId": "hin_1", "stepRunId": "step_1" }));
        let pending = HumanInputPending {
            request_id: "hin_1".to_owned(),
            step_run_id: "step_1".to_owned(),
            question: "Ship it?".to_owned(),
        };
        assert_eq!(still_pending(error).attached(), Some(&pending));
        assert!(
            still_pending(OrreryError::plain("no"))
                .attached::<HumanInputPending>()
                .is_none()
        );
    }

    #[test]
    fn issues_of_the_wrong_shape_are_no_validation() {
        let found =
            json!({ "errors": [{ "path": ".rubric", "message": "missing" }], "warnings": [{ "message": "old" }] });
        let read = read_validation(&found).unwrap();
        assert_eq!(read.errors[0].path.as_deref(), Some(".rubric"));
        assert_eq!(read.warnings[0].message, "old");
        assert_eq!(read_validation(&json!({})), Some(NodeValidation::default()));
        for nonsense in [
            json!({ "errors": "bad" }),
            json!({ "errors": [{ "path": 1, "message": "a" }] }),
            json!({ "warnings": [{}] }),
        ] {
            assert_eq!(read_validation(&nonsense), None);
        }
    }
}
