//! Account status and usage limits on the Codex app-server route (#1164), read from Codex itself
//! on the user's own `codex login`. Orrery never reads Codex's credential files and never calls a
//! login, logout or token method; it only asks `account/read` and `account/rateLimits/read` and
//! listens for `account/updated` and `account/rateLimits/updated`.
//!
//! - **Account:** the kind of login (`apiKey`, `chatgpt`, ...) and, for ChatGPT, the plan. The
//!   user id Codex reports is compared to notice a switched account, never logged; the email
//!   and workspace name are never read. Codex reports a user id only for ChatGPT logins, so for
//!   other logins of the same kind the account's continuity cannot be verified
//!   ([`codex_account_continuity`]), and Orrery does not claim it.
//! - **Usage limits:** the snapshots Codex reports per limit bucket (each window's used percent,
//!   length and reset time), each merged only with Codex's sparse updates to the same bucket. A
//!   turn Codex fails with `usageLimitExceeded` or `rateLimitExceeded` names the window and its
//!   reset time when what Codex reported during that turn names exactly one window at its limit.

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_contracts::agents::{AgentUsageLimits, AgentUsageWindow};
use orrery_js::json::number;
use orrery_js::number::{round, to_string};
use serde::Serialize;
use serde_json::Value;

use crate::json::{nullable_string, text};

/// The kinds of account Codex reports, or `none`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum CodexAccountKind {
    #[serde(rename = "none")]
    None,
    #[serde(rename = "apiKey")]
    ApiKey,
    #[serde(rename = "chatgpt")]
    Chatgpt,
    #[serde(rename = "amazonBedrock")]
    AmazonBedrock,
    #[serde(rename = "gcp")]
    Gcp,
}

impl CodexAccountKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ApiKey => "apiKey",
            Self::Chatgpt => "chatgpt",
            Self::AmazonBedrock => "amazonBedrock",
            Self::Gcp => "gcp",
        }
    }

    /// The kind an account's `type` names. `none` is not a type Codex reports.
    pub(crate) fn of_type(name: Option<&str>) -> Option<Self> {
        [Self::ApiKey, Self::Chatgpt, Self::AmazonBedrock, Self::Gcp]
            .into_iter()
            .find(|kind| Some(kind.as_str()) == name)
    }
}

/// What Orrery keeps of the account Codex runs on: never its email, workspace name or user id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexAccountStatus {
    pub kind: CodexAccountKind,
    /// The ChatGPT plan, when Codex reports one.
    pub plan_type: Option<String>,
}

/// Who the account is, to notice a switch: the kind and Codex's user id. Compared, never logged,
/// so it has no `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct CodexAccountIdentity {
    pub status: CodexAccountStatus,
    pub user_id: Option<String>,
    pub signed_out: bool,
}

/// An `account/read` answer as the account it names; `None` for a shape Orrery does not know.
pub fn codex_account_identity(answer: &Value) -> Option<CodexAccountIdentity> {
    let answer = answer.as_object()?;
    let requires_openai_auth = answer.get("requiresOpenaiAuth")?.as_bool()?;
    let user_id = nullable_string(answer.get("userId"))?;
    let account = answer.get("account")?;
    if account.is_null() {
        return Some(CodexAccountIdentity {
            status: CodexAccountStatus {
                kind: CodexAccountKind::None,
                plan_type: None,
            },
            user_id: user_id.map(str::to_owned),
            signed_out: requires_openai_auth,
        });
    }
    let account = account.as_object()?;
    let kind = CodexAccountKind::of_type(account.get("type").and_then(Value::as_str))?;
    let plan_type = match kind {
        CodexAccountKind::Chatgpt => nullable_string(account.get("planType"))?,
        CodexAccountKind::None | CodexAccountKind::ApiKey | CodexAccountKind::AmazonBedrock | CodexAccountKind::Gcp => {
            None
        }
    };
    Some(CodexAccountIdentity {
        status: CodexAccountStatus {
            kind,
            plan_type: plan_type.map(str::to_owned),
        },
        user_id: user_id.map(str::to_owned),
        signed_out: false,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexAccountContinuity {
    Same,
    Different,
    Unverifiable,
}

/// Whether `now` is the account a session started on (`then`): `Different` when the kind of login
/// or a reported user id differs, `Same` only when both carry the same user id, and
/// `Unverifiable` otherwise. Codex 0.171.0 reports a user id only for ChatGPT logins, so two API-key
/// (or other) logins of the same kind cannot be told apart: Orrery does not claim they are the same.
pub fn codex_account_continuity(now: &CodexAccountIdentity, then: &CodexAccountIdentity) -> CodexAccountContinuity {
    if now.status.kind != then.status.kind {
        return CodexAccountContinuity::Different;
    }
    match (&now.user_id, &then.user_id) {
        (Some(now), Some(then)) if now == then => CodexAccountContinuity::Same,
        (Some(_), Some(_)) => CodexAccountContinuity::Different,
        (None, _) | (_, None) => CodexAccountContinuity::Unverifiable,
    }
}

/// The bucket a snapshot belongs to: its `limitId`, Codex's own `codex` when it names none.
pub fn codex_limit_bucket(limit_id: Option<&str>) -> &str {
    limit_id.unwrap_or("codex")
}

/// Unix seconds as an ISO time, or `None` for a time a JS date cannot hold.
pub fn codex_reset_time(seconds: Option<f64>) -> Option<String> {
    const MAX_DATE_MS: f64 = 8.64e15;
    let ms = seconds? * 1_000.0;
    #[allow(clippy::cast_possible_truncation)] // within MAX_DATE_MS, checked; a date drops the fraction
    (ms.abs() <= MAX_DATE_MS).then(|| orrery_js::date::to_iso_string(ms as i64))
}

/// One usage-limit window as Codex reports it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexRateLimitWindow {
    pub used_percent: f64,
    pub window_duration_mins: Option<f64>,
    /// Unix seconds.
    pub resets_at: Option<f64>,
}

/// What Orrery keeps of a usage-limit snapshot.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexRateLimits {
    pub limit_id: Option<String>,
    pub limit_name: Option<String>,
    pub primary: Option<CodexRateLimitWindow>,
    pub secondary: Option<CodexRateLimitWindow>,
    pub plan_type: Option<String>,
    pub rate_limit_reached_type: Option<String>,
}

fn nullable_number(value: Option<&Value>) -> bool {
    value.is_none_or(|v| v.is_null() || v.is_number())
}

fn window_problem(window: Option<&Value>, name: &str) -> Option<String> {
    let window = window.filter(|w| !w.is_null())?;
    let known = window.is_object()
        && window.get("usedPercent").is_some_and(Value::is_number)
        && nullable_number(window.get("windowDurationMins"))
        && nullable_number(window.get("resetsAt"));
    (!known).then(|| format!("a {name} usage-limit window without its used percent, length and reset time"))
}

/// What is wrong with a `RateLimitSnapshot` Codex sent, for the fields Orrery reads; `None` when nothing is.
pub fn codex_rate_limits_problem(snapshot: &Value) -> Option<String> {
    if !snapshot.is_object() {
        return Some("a usage-limit snapshot that is not an object".to_owned());
    }
    for field in ["limitId", "limitName", "planType", "rateLimitReachedType"] {
        if nullable_string(snapshot.get(field)).is_none() {
            return Some(format!("a usage-limit snapshot whose {field} is not a string"));
        }
    }
    window_problem(snapshot.get("primary"), "primary")
        .or_else(|| window_problem(snapshot.get("secondary"), "secondary"))
}

fn read_window(window: Option<&Value>) -> Option<CodexRateLimitWindow> {
    let window = window?.as_object()?;
    let field = |name: &str| window.get(name).and_then(Value::as_f64);
    Some(CodexRateLimitWindow {
        used_percent: field("usedPercent")?,
        window_duration_mins: field("windowDurationMins"),
        resets_at: field("resetsAt"),
    })
}

/// A checked snapshot ([`codex_rate_limits_problem`] first) merged into the last one of the same
/// bucket: Codex's updates are sparse, so a field it leaves null keeps what was known. A previous
/// snapshot of another bucket contributes nothing.
pub fn merge_codex_rate_limits(previous: Option<&CodexRateLimits>, snapshot: &Value) -> CodexRateLimits {
    let previous = previous
        .filter(|p| codex_limit_bucket(p.limit_id.as_deref()) == codex_limit_bucket(text(snapshot, "limitId")))
        .cloned()
        .unwrap_or_default();
    let field = |name: &str, known: Option<String>| text(snapshot, name).map(str::to_owned).or(known);
    CodexRateLimits {
        limit_id: field("limitId", previous.limit_id),
        limit_name: field("limitName", previous.limit_name),
        primary: read_window(snapshot.get("primary")).or(previous.primary),
        secondary: read_window(snapshot.get("secondary")).or(previous.secondary),
        plan_type: field("planType", previous.plan_type),
        rate_limit_reached_type: field("rateLimitReachedType", previous.rate_limit_reached_type),
    }
}

/// A window's length as a person says it.
fn window_name(mins: Option<f64>) -> String {
    let Some(mins) = mins else {
        return "usage window".to_owned();
    };
    if mins == 10_080.0 {
        "weekly window".to_owned()
    } else if mins % 1_440.0 == 0.0 {
        format!("{}-day window", to_string(mins / 1_440.0))
    } else if mins % 60.0 == 0.0 {
        format!("{}-hour window", to_string(mins / 60.0))
    } else {
        format!("{}-minute window", to_string(mins))
    }
}

/// Codex's usage limits, one snapshot per bucket, as the agent's usage limits (#1179): each window
/// named as a person says it, with the bucket's name when Codex gives one, and its reset as an ISO time.
pub fn codex_agent_usage_limits<'a>(
    buckets: impl IntoIterator<Item = &'a CodexRateLimits>,
    observed_at: &str,
) -> AgentUsageLimits {
    let mut windows = Vec::new();
    let mut plan: Option<String> = None;
    for bucket in buckets {
        if plan.is_none() {
            plan.clone_from(&bucket.plan_type);
        }
        let label = bucket
            .limit_name
            .as_deref()
            .or_else(|| bucket.limit_id.as_deref().filter(|id| !id.is_empty() && *id != "codex"))
            .filter(|label| !label.is_empty());
        for window in [bucket.primary, bucket.secondary].into_iter().flatten() {
            let name = window_name(window.window_duration_mins);
            windows.push(AgentUsageWindow {
                name: label.map_or_else(|| name.clone(), |label| format!("{label} {name}")),
                used_percent: window.used_percent,
                window_duration_mins: window.window_duration_mins,
                resets_at: codex_reset_time(window.resets_at),
            });
        }
    }
    AgentUsageLimits {
        observed_at: observed_at.to_owned(),
        plan: plan.filter(|plan| !plan.is_empty()),
        windows,
    }
}

/// The window that ran out, when the evidence names exactly one: among the snapshots Codex
/// reported during the turn, the one window at or over 100%. Several, or none, name no window.
fn limiting_window(reported: &[CodexRateLimits]) -> Option<CodexRateLimitWindow> {
    let mut full = reported
        .iter()
        .flat_map(|limits| [limits.primary, limits.secondary])
        .flatten()
        .filter(|window| window.used_percent >= 100.0);
    let first = full.next()?;
    full.next().is_none().then_some(first)
}

/// The failure for a turn Codex ended because a usage or rate limit was reached, naming the window
/// and its reset time when what Codex reported during the turn names exactly one; `None` for
/// any other failure. `reported` is the snapshots Codex sent during the turn, never older ones.
pub fn codex_usage_limit_failure(
    agent_id: &str,
    codex_error_info: Option<&Value>,
    reported: &[CodexRateLimits],
) -> Option<OrreryError> {
    let kind = match codex_error_info.and_then(Value::as_str) {
        Some("usageLimitExceeded") => "usage",
        Some("rateLimitExceeded") => "rate",
        _ => return None,
    };
    let window = limiting_window(reported);
    let resets = window.and_then(|w| codex_reset_time(w.resets_at));
    let what = match window {
        None => "Codex reported no single window at its limit for this turn".to_owned(),
        Some(w) => format!(
            "the {} is {}% used{}",
            window_name(w.window_duration_mins),
            to_string(round(w.used_percent)),
            resets.as_ref().map_or_else(
                || ", and Codex reported no reset time".to_owned(),
                |at| format!(" and resets at {at}")
            )
        ),
    };
    Some(
        OrreryError::new(
            ErrorCode::AgentProtocol,
            format!(
                "agent {agent_id}: Codex stopped the turn because the {kind} limit of its login is reached: {what}."
            ),
        )
        .with_details(json!({
            "agentId": agent_id,
            "reason": format!("codex-{kind}-limit"),
            "window": window.map(|w| json!({
                "durationMins": w.window_duration_mins.map(number),
                "usedPercent": number(w.used_percent),
                "resetsAt": resets,
            })),
        })),
    )
}

/// The refusal of a new turn once Codex reports the user signed out.
pub fn codex_signed_out(agent_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::NotSupported,
        format!(
            "agent {agent_id}: Codex is no longer signed in. Run `codex login` as the account Orrery runs Codex as \
             (with the same CODEX_HOME); Orrery does not sign in to Codex itself."
        ),
    )
    .with_details(json!({ "agentId": agent_id, "reason": "codex-login-required" }))
}

/// The refusal of a new turn once Codex reports another account than the session started on.
pub fn codex_account_switched(agent_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::NotSupported,
        format!(
            "agent {agent_id}: Codex is now signed in to another account than this session started on. Orrery \
             starts no new turn on it; start a new session to run on the new account."
        ),
    )
    .with_details(json!({ "agentId": agent_id, "reason": "codex-account-switched" }))
}

#[cfg(test)]
mod tests;
