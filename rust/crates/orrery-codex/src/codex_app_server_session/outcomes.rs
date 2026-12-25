//! What a session decides from what it was given, and the fixed wording of what it refuses.

use std::time::Duration;

use orrery_base::child_process::ProcessExit;
use orrery_base::{ErrorCode, JsonObject, OrreryError, Promise, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    CodeReviewTarget, PermissionBasis, PermissionExplanation, PermissionRuleLayer, PermissionRuleRecord,
};
use orrery_guards::codex_image::{CODEX_VERIFIED_IMAGES, pin};
use orrery_js::regexp;
use orrery_js::string::trim;
use orrery_model::PermissionDecision;
use serde_json::Value;

use super::options::{CodexFork, CodexForkBoundary};
use crate::codex_app_server_account::{CodexRateLimits, codex_usage_limit_failure};
use crate::codex_app_server_config::codex_workspace_overlap;
use crate::codex_protocol::v0_180_0::types::ReviewTarget;
use crate::json::{is_integer, stringify, text};

fn fork_refused(agent_id: &str, why: &str, refusal: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("agent {agent_id}: cannot fork a Codex thread: {why}"),
    )
    .with_details(json!({ "agentId": agent_id, "forkRefusal": refusal }))
}

/// Refuses a fork Orrery cannot open as asked (#1175), before anything starts: a resume asked for
/// as well, an empty source or fork point, source roots Orrery was not given, or a workspace that
/// cannot be resolved or that meets the source's (two sessions must never write the same files).
pub fn codex_fork_refusal(
    agent_id: &str,
    cwd: &str,
    resume_thread_id: Option<&str>,
    fork: &CodexFork,
) -> Option<OrreryError> {
    let refuse = |why, refusal| Some(fork_refused(agent_id, why, refusal));
    let blank = |text: &str| trim(text).is_empty();
    if resume_thread_id.is_some_and(|id| !blank(id)) {
        return refuse("a session is either resumed or forked, not both", "resume-and-fork");
    }
    if blank(&fork.session_id) {
        return refuse("the source has no thread id", "source-id");
    }
    if blank(&fork.at) {
        return refuse("a fork needs the fixed turn it keeps history up to", "fork-point");
    }
    if fork.source_roots.is_empty() {
        return refuse(
            "Orrery does not know where the source could write",
            "unknown-source-roots",
        );
    }
    codex_fork_workspace_refusal(agent_id, &[cwd.to_owned()], fork)
}

/// The caller's history authority for a fork (#1175), asked for the fork's fixed boundary; a
/// refusal is the fork's.
pub(super) async fn authorize_fork(agent_id: &str, fork: &CodexFork) -> Result<()> {
    let boundary = CodexForkBoundary {
        session_id: fork.session_id.clone(),
        at: fork.at.clone(),
    };
    (fork.authorize)(boundary).await.map_err(|error| {
        let refused = fork_refused(
            agent_id,
            "the session is not allowed everything in the source's history",
            "history-authority",
        );
        if !error.is_orrery() {
            return refused;
        }
        let mut details = refused.details().cloned().unwrap_or_default();
        details.insert("cause".into(), error.code().as_str().into());
        refused.with_details(details)
    })
}

/// The fork's workspace against the source's, as [`codex_fork_refusal`] checks it.
pub(super) fn codex_fork_workspace_refusal(agent_id: &str, ours: &[String], fork: &CodexFork) -> Option<OrreryError> {
    let mut theirs = vec![fork.source_cwd.clone()];
    theirs.extend(fork.source_roots.iter().cloned());
    let problem = codex_workspace_overlap(ours, &theirs)?;
    Some(if problem.starts_with("Orrery could not resolve") {
        fork_refused(agent_id, &problem, "unverified-workspace")
    } else {
        fork_refused(
            agent_id,
            "a fork works in its own workspace, never in or around the one it branched from",
            "shared-workspace",
        )
    })
}

/// Provider errors can carry private context: only the failed recovery boundary is reported, as on
/// the ACP route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CodexRecoveryFailure {
    MissingThreadId,
    LoadFailed,
}

pub(super) fn codex_recovery_failure(reason: CodexRecoveryFailure) -> OrreryError {
    match reason {
        CodexRecoveryFailure::MissingThreadId => OrreryError::new(
            ErrorCode::ConfigInvalid,
            "Required agent context recovery needs a nonempty resumeThreadId.",
        )
        .with_details(json!({ "contextRecoveryReason": "missing-thread-id" })),
        CodexRecoveryFailure::LoadFailed => OrreryError::new(
            ErrorCode::AgentProtocol,
            "Required agent context could not be loaded; no fresh session was opened.",
        )
        .with_details(json!({ "contextRecoveryReason": "load-failed" })),
    }
}

/// An allow by an explicit typed rule a person wrote (the config or the sidecar), not the
/// fallthrough or Orrery's default rules: the only allow a judge's allow of another effect of the
/// same ask may be bundled with (Cal on #1643).
pub(super) fn explicitly_allowed(explained: &PermissionExplanation) -> bool {
    explained.decision == PermissionDecision::Allow
        && explained.basis == PermissionBasis::Rule
        && explained
            .origin
            .as_ref()
            .is_some_and(|origin| origin.layer != PermissionRuleLayer::Default)
}

/// Codex's `review/start` target for Orrery's review target (#1176), refusing a malformed one.
pub fn codex_review_target(agent_id: &str, target: &CodeReviewTarget) -> Result<ReviewTarget> {
    let bad = |why: &str| {
        OrreryError::new(
            ErrorCode::NotSupported,
            format!("agent {agent_id}: a code review target {why}"),
        )
        .with_details(json!({ "agentId": agent_id }))
    };
    match target {
        CodeReviewTarget::UncommittedChanges => Ok(ReviewTarget::UncommittedChanges),
        CodeReviewTarget::BaseBranch { branch } if trim(branch).is_empty() || branch.starts_with('-') => {
            Err(bad("needs a branch name"))
        }
        CodeReviewTarget::BaseBranch { branch } => Ok(ReviewTarget::BaseBranch { branch: branch.clone() }),
        CodeReviewTarget::Commit { sha, .. } if !regexp!("^[0-9a-fA-F]{4,64}$").test(sha) => {
            Err(bad("needs a commit sha"))
        }
        CodeReviewTarget::Commit { sha, title } => Ok(ReviewTarget::Commit {
            sha: sha.clone(),
            title: title.clone(),
        }),
    }
}

/// See [`command_step_authority`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandStepAuthority {
    Allowed,
    ImplicitAllow,
    Refused,
}

impl CommandStepAuthority {
    pub fn as_str(self) -> &'static str {
        match self {
            CommandStepAuthority::Allowed => "allowed",
            CommandStepAuthority::ImplicitAllow => "implicit-allow",
            CommandStepAuthority::Refused => "refused",
        }
    }
}

/// Whether a command step may run on Orrery's decision (#1180): `Allowed` only by an explicit
/// allow, from a rule a person wrote in the config or recorded in the permission sidecar, or by a
/// person's one-time allow. An allow from the policy's fallthrough, a built-in default rule or a
/// judge is `ImplicitAllow`, which alone never runs one. Anything else is `Refused`; a deny always
/// wins.
pub fn command_step_authority(decision: &str, rule: Option<&PermissionRuleRecord>) -> CommandStepAuthority {
    if decision == "ask:allow_once" {
        return CommandStepAuthority::Allowed;
    }
    if decision != "allow" {
        return CommandStepAuthority::Refused;
    }
    let explicit = rule.is_some_and(|rule| {
        rule.basis == PermissionBasis::Rule
            && matches!(
                rule.layer,
                Some(PermissionRuleLayer::Config | PermissionRuleLayer::Sidecar)
            )
            && rule.judge.is_none()
    });
    if explicit {
        CommandStepAuthority::Allowed
    } else {
        CommandStepAuthority::ImplicitAllow
    }
}

/// Whether a policy decision leaves a command step to its trusted grant (#1852,
/// `CommandOptions::trusted_step`): an allow, or an ask with nobody to answer it (a granted step asks
/// nobody). A deny, a protected path, an expired or cancelled ask, or any decision this does not
/// know is never overridden.
pub fn command_grantable(decision: &str) -> bool {
    decision == "allow" || decision == "ask:no-answerer"
}

/// What is wrong with a `command/exec` answer, or `None` when it is Codex's final result.
pub fn command_exec_answer_problem(answer: &Value) -> Option<&'static str> {
    let good = answer.get("exitCode").is_some_and(is_integer)
        && text(answer, "stdout").is_some()
        && text(answer, "stderr").is_some();
    (!good).then_some("a command/exec answer without its exit code and output")
}

/// What a finished turn tells Orrery.
pub fn codex_stop_reason(agent_id: &str, turn: &Value, reported: &[CodexRateLimits]) -> Result<StopReason> {
    let status = turn.get("status");
    let word = status.and_then(Value::as_str);
    match word {
        Some("completed") => return Ok(StopReason::EndTurn),
        Some("interrupted") => return Ok(StopReason::Cancelled),
        _ => {}
    }
    let error = turn.get("error").filter(|error| error.is_object());
    let message = if word == Some("failed") {
        let limited =
            error.and_then(|error| codex_usage_limit_failure(agent_id, error.get("codexErrorInfo"), reported));
        if let Some(limited) = limited {
            return Err(limited);
        }
        let why = error
            .and_then(|error| text(error, "message"))
            .filter(|message| !message.is_empty())
            .map(|message| format!(": {message}"));
        format!("agent {agent_id}: Codex failed the turn{}", why.unwrap_or_default())
    } else {
        let status = status.map_or_else(|| "undefined".to_owned(), stringify);
        format!("agent {agent_id}: Codex ended the turn with status {status}")
    };
    Err(OrreryError::new(ErrorCode::AgentProtocol, message)
        .with_details(json!({ "agentId": agent_id, "status": status.cloned().unwrap_or(Value::Null) })))
}

/// How long Orrery watches for Codex's own exit once its connection closed during the handshake.
pub(super) const STARTUP_EXIT_WAIT_MS: u64 = 1_000;

/// The process's exit if it is observed within `ms`, otherwise `None`.
pub(super) async fn exited_within(exited: Promise<Result<ProcessExit>>, ms: u64) -> Option<ProcessExit> {
    tokio::time::timeout(Duration::from_millis(ms), exited).await.ok()?.ok()
}

/// A startup failure Orrery recognizes in Codex's stderr, reported by a fixed reason and diagnosis.
/// Nothing captured (text, paths, values) is ever repeated.
struct StartupDiagnosis {
    reason: &'static str,
    diagnosis: &'static str,
}

fn startup_diagnosis(stderr: &str) -> Option<StartupDiagnosis> {
    if regexp!(r#"approval_policy = "untrusted" is no longer supported"#).test(stderr) {
        return Some(StartupDiagnosis {
            reason: "untrusted-approval-policy",
            diagnosis: "a Codex config sets approval_policy = \"untrusted\", which this Codex no longer supports",
        });
    }
    if regexp!(r"CODEX_HOME points to .*, but that path (does not exist|is not a directory)").test(stderr) {
        return Some(StartupDiagnosis {
            reason: "codex-home-missing",
            diagnosis: "CODEX_HOME does not name an existing directory",
        });
    }
    None
}

/// The failure for a Codex app-server that stopped answering before the handshake finished. It
/// carries no cause: the transport's close error can embed an underlying stream error's text.
pub(super) fn codex_startup_failure(
    agent_id: &str,
    exit: Option<&ProcessExit>,
    stopped: bool,
    stderr: &str,
) -> OrreryError {
    let known = startup_diagnosis(stderr);
    let how = match exit {
        None => format!(
            "closed its connection before Orrery's handshake finished, and Orrery {}",
            if stopped {
                "stopped it"
            } else {
                "attempted to stop it but did not see it exit"
            }
        ),
        Some(exit) => match exit.exit_code() {
            Some(code) => format!("exited with code {code} before Orrery's handshake finished"),
            None => {
                let by = exit
                    .signal
                    .map_or_else(|| "a signal".to_owned(), |signal| signal.to_string());
                format!("was stopped by {by} before Orrery's handshake finished")
            }
        },
    };
    let why = known.as_ref().map_or_else(
        || {
            ". Orrery does not recognize its reason and does not repeat Codex's output; run `codex app-server` as \
             the account Orrery runs Codex as to see it"
                .to_owned()
        },
        |known| format!(": {}", known.diagnosis),
    );
    let mut details = JsonObject::new();
    details.insert("agentId".into(), agent_id.into());
    details.insert(
        "reason".into(),
        known.map_or("unrecognized", |known| known.reason).into(),
    );
    details.insert("exited".into(), exit.is_some().into());
    match exit {
        Some(exit) => {
            details.insert("exitCode".into(), json!(exit.exit_code()));
            details.insert("signal".into(), json!(exit.signal.map(|signal| signal.to_string())));
        }
        None => {
            details.insert("stopped".into(), stopped.into());
        }
    }
    OrreryError::new(
        ErrorCode::AgentTransport,
        format!("agent {agent_id}: the Codex app-server {how}{why}"),
    )
    .with_details(Value::Object(details))
}

/// Orrery refuses a Codex it cannot attest as a verified build for this machine (#1162).
pub(super) fn codex_image_refusal(agent_id: &str, target: &str, why: &str, details: Option<Value>) -> OrreryError {
    let verified: Vec<&str> = CODEX_VERIFIED_IMAGES
        .iter()
        .filter(|(_, targets)| pin(targets, target).is_some())
        .map(|(version, _)| *version)
        .collect();
    let mut out = JsonObject::new();
    out.insert("agentId".into(), agent_id.into());
    out.insert("reason".into(), "codex-image-unverified".into());
    out.insert("platform".into(), target.into());
    if let Some(Value::Object(details)) = details {
        out.extend(details);
    }
    let known = if verified.is_empty() {
        String::new()
    } else {
        format!(". Orrery verified Codex {} for {target}", verified.join(", "))
    };
    OrreryError::new(
        ErrorCode::NotSupported,
        format!("agent {agent_id}: {why}{known}. Orrery does not start this session."),
    )
    .with_details(Value::Object(out))
}

/// Whether an environment name would give Codex an executor of its own choosing (#1171 review):
/// `CODEX_EXEC_SERVER_URL` and the `CODEX_EXEC_SERVER_NOISE_*` relay settings Codex 0.180.0 reads,
/// matched as a prefix and case-insensitively so a later setting of the same family counts too.
pub fn is_codex_executor_override(name: &str) -> bool {
    name.to_uppercase().starts_with("CODEX_EXEC_SERVER_")
}
