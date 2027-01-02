//! What a Claude Agent SDK session reports about usage and limits (#1127), from what Claude Code
//! itself sends: each turn's token use and estimated cost, the subscription limit status it
//! reports for a claude.ai sign-in, and a limit that ended a turn. Orrery calls no usage endpoint
//! and reads no credentials for any of it (#1118), and keeps no CLI text: only numbers, known
//! limit names and times.

use orrery_base::{ErrorCode, JsonObject, OrreryError, json};
use orrery_contracts::acp::{Cost, Notice, SessionUpdate, UsageUpdate};
use orrery_js::json::number as json_number;
use orrery_js::{date, number};
use serde_json::Value;

use crate::js::{count_of, number_of, text_of};

/// A limit Orrery knows, and its name for people. Claude Code's other text is never kept.
fn known_limit(info: Option<&Value>) -> Option<(&'static str, &'static str)> {
    Some(match text_of(info?.get("rateLimitType"))? {
        "five_hour" => ("five_hour", "5-hour"),
        "seven_day" => ("seven_day", "weekly"),
        "seven_day_opus" => ("seven_day_opus", "weekly Opus"),
        "seven_day_sonnet" => ("seven_day_sonnet", "weekly Sonnet"),
        "seven_day_overage_included" => ("seven_day_overage_included", "weekly"),
        "overage" => ("overage", "extra usage"),
        _ => return None,
    })
}

/// The limit's type when it is one Orrery knows; Claude Code's other text is never kept.
pub fn limit_type(info: Option<&Value>) -> Option<&'static str> {
    known_limit(info).map(|(kind, _)| kind)
}

/// A limit's name for people: `the 5-hour limit`, or `the usage limit` for one Orrery does not know.
pub fn limit_name(info: Option<&Value>) -> String {
    known_limit(info).map_or_else(|| "the usage limit".to_owned(), |(_, name)| format!("the {name} limit"))
}

/// When a limit resets, from Claude Code's seconds (or milliseconds) since the epoch.
fn reset_ms(at: Option<&Value>) -> Option<i64> {
    let at = number_of(at).filter(|at| *at > 0.0)?;
    let ms = if at < 1e12 { at * 1000.0 } else { at };
    (ms <= date::MAX_TIME as f64).then_some(ms as i64)
}

/// When a limit resets, as an ISO time.
pub fn reset_time(at: Option<&Value>) -> Option<String> {
    reset_ms(at).map(date::to_iso_string)
}

/// The last main-loop call of a turn: its usage and the model that served it.
#[derive(Clone, Debug)]
pub struct CallSample {
    /// As an assistant message carries it.
    pub usage: Value,
    pub model: String,
}

/// The turn's usage as an ACP `usage_update`: the context the turn's last main-loop call used
/// against that call's own model's window, the session's estimated cost so far, and its token
/// totals per kind. `None` without a sample from this turn, or when the result reports no window
/// for the sample's model: nothing is measured against another model's window.
pub fn usage_update(m: &Value, sample: Option<&CallSample>) -> Option<SessionUpdate> {
    let sample = sample?;
    let models = m.get("modelUsage").and_then(Value::as_object);
    let count = |of: &Value, key: &str| count_of(of.get(key)).unwrap_or(0.0);
    let size = models
        .and_then(|models| models.get(&sample.model))
        .map_or(0.0, |u| count(u, "contextWindow"));
    if size == 0.0 {
        return None;
    }
    let used = [
        "input_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
        "output_tokens",
    ]
    .iter()
    .map(|key| count(&sample.usage, key))
    .sum();
    let total = |key: &str| json_number(models.into_iter().flatten().map(|(_, u)| count(u, key)).sum());
    let meta = json!({
        "orrery": {
            "tokens": {
                "input": total("inputTokens"),
                "output": total("outputTokens"),
                "cacheRead": total("cacheReadInputTokens"),
                "cacheCreation": total("cacheCreationInputTokens"),
            },
            "costIsEstimate": true,
        },
    });
    Some(SessionUpdate::UsageUpdate(UsageUpdate {
        used,
        size,
        cost: cost_of(m).map(|amount| Cost {
            amount,
            currency: "USD".to_owned(),
            meta: None,
        }),
        meta: meta.as_object().cloned(),
    }))
}

fn cost_of(m: &Value) -> Option<f64> {
    number_of(m.get("total_cost_usd")).filter(|cost| *cost >= 0.0)
}

/// A notice for a limit Claude Code says is close or reached (`allowed_warning`, `rejected`);
/// nothing for `allowed`. Only for a claude.ai sign-in: API keys and cloud providers report none.
pub fn rate_limit_notice(info: &Value) -> Option<SessionUpdate> {
    let status = text_of(info.get("status"))?;
    let resets = reset_time(info.get("resetsAt"));
    let limit = limit_name(Some(info));
    let (severity, title) = match status {
        "rejected" => ("error", format!("Claude reached {limit} of its subscription")),
        "allowed_warning" => {
            let used = number_of(info.get("utilization")).map_or_else(String::new, |used| {
                let percent = number::round(if used <= 1.0 { used * 100.0 } else { used });
                format!(" ({}% used)", number::to_string(percent))
            });
            (
                "warning",
                format!("Claude is close to {limit} of its subscription{used}"),
            )
        }
        _ => return None,
    };
    let mut rate_limit = JsonObject::new();
    rate_limit.insert("status".to_owned(), status.into());
    if let Some(kind) = limit_type(Some(info)) {
        rate_limit.insert("type".to_owned(), kind.into());
    }
    if let Some(resets) = &resets {
        rate_limit.insert("resetsAt".to_owned(), resets.clone().into());
    }
    let mut meta = JsonObject::new();
    meta.insert("orrery".to_owned(), json!({ "rateLimit": rate_limit }));
    let description = resets.map_or_else(
        || "Claude Code did not say when it resets.".to_owned(),
        |resets| format!("It resets at {resets}."),
    );
    Some(SessionUpdate::Notice(
        Notice::new(severity, title)
            .with_description(description)
            .with_meta(meta),
    ))
}

/// What a session knows about limits when a turn ends.
#[derive(Clone, Copy, Debug)]
pub struct LimitEvidence<'a> {
    /// The latest limit status Claude Code reported.
    pub rate_limit: Option<&'a Value>,
    /// A call of this turn failed on a rate limit.
    pub rate_limited_call: bool,
    /// Claude Code reported the limit reached during this turn.
    pub rejected_in_turn: bool,
    pub now: i64,
}

/// The step failure for a turn a limit ended. A subscription limit: its latest status is still
/// reached (not lifted since, reset not passed) and this turn has evidence of it (Claude Code
/// reported it reached during the turn, or a call failed on a rate limit). An API rate limit (an
/// API key's): a call failed on a rate limit, or the result is HTTP 429. `None` otherwise.
pub fn usage_limit_failure(agent_id: &str, m: &Value, o: LimitEvidence<'_>) -> Option<OrreryError> {
    let failed = m.get("is_error") == Some(&Value::Bool(true)) || text_of(m.get("subtype")) != Some("success");
    if !failed {
        return None;
    }
    let api_evidence = o.rate_limited_call || number_of(m.get("api_error_status")) == Some(429.0);
    // The latest limit status Claude Code reported, while its reset has not passed.
    let resets_at = reset_ms(o.rate_limit.and_then(|limit| limit.get("resetsAt")));
    let reached = o
        .rate_limit
        .is_some_and(|limit| text_of(limit.get("status")) == Some("rejected"))
        && resets_at.is_none_or(|at| at > o.now);
    // A subscription limit needs it still reached and this turn's evidence of it; an earlier or
    // since-lifted status stays advisory.
    if reached && (o.rejected_in_turn || api_evidence) {
        let mut details = JsonObject::new();
        details.insert("agentId".to_owned(), agent_id.into());
        details.insert("reason".to_owned(), "usage-limit".into());
        if let Some(limit) = limit_type(o.rate_limit) {
            details.insert("limit".to_owned(), limit.into());
        }
        let resets = match resets_at.map(date::to_iso_string) {
            Some(at) => {
                let resets = format!("It resets at {at}; run the step again after that.");
                details.insert("resetsAt".to_owned(), at.into());
                resets
            }
            None => "Claude Code did not say when it resets; check `/usage` in Claude Code.".to_owned(),
        };
        return Some(
            OrreryError::new(
                ErrorCode::AgentTransport,
                format!(
                    "agent {agent_id}: Claude reached {} of its subscription, so the step ended. {resets}",
                    limit_name(o.rate_limit)
                ),
            )
            .with_details(details),
        );
    }
    if !api_evidence {
        return None;
    }
    Some(
        OrreryError::new(
            ErrorCode::AgentTransport,
            format!(
                "agent {agent_id}: Claude's API rate limit was hit (HTTP 429) and Claude Code stopped retrying, \
                 so the step ended. Wait a little and run it again."
            ),
        )
        .with_details(json!({ "agentId": agent_id, "reason": "rate-limit" })),
    )
}

const SIGN_IN: &str = "Claude did not accept the agent's sign-in or API key";
const SIGN_IN_AGAIN: &str = "Sign in to Claude Code again, or check the agent's API key, then run the step again.";
const CHECK_ACCOUNT: &str = "Check the Claude account and its organization, then run the step again.";
const TEMPORARY: &str = "This is usually temporary; run the step again in a while.";

/// What to say of each kind of failed model call Claude Code names (`SDKAssistantMessageError`,
/// #2672): a reason, what happened and what to do. Fixed text: Claude Code's own stays out.
fn call_failure_words(kind: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match kind {
        "authentication_failed" => ("sign-in", SIGN_IN, SIGN_IN_AGAIN),
        "cloud_credential_error" => (
            "sign-in",
            "the cloud provider's credentials for Claude did not work",
            "Check them, then run the step again.",
        ),
        "oauth_org_not_allowed" => (
            "account",
            "the organization does not allow this Claude sign-in",
            CHECK_ACCOUNT,
        ),
        "account_on_hold" => ("account", "the Claude account is on hold", CHECK_ACCOUNT),
        "verification_required" => ("account", "the Claude account has to be verified first", CHECK_ACCOUNT),
        "billing_error" => (
            "billing",
            "the Claude account has no credit left or a billing problem",
            "Check its billing, then run the step again.",
        ),
        "model_not_found" => (
            "model",
            "Claude does not offer the agent's model to this account, or there is no such model",
            "Choose another model for the agent.",
        ),
        "overloaded" => ("server", "Claude's API is overloaded", TEMPORARY),
        "server_error" => ("server", "Claude's API had a server error", TEMPORARY),
        "invalid_request" => (
            "request",
            "Claude's API refused the request",
            "Check that the Claude account's organization is active, and the agent's model and settings.",
        ),
        "max_output_tokens" => (
            "output-limit",
            "Claude's answer was longer than the model's output limit",
            "Ask for less in one step.",
        ),
        _ => return None,
    })
}

/// The kind an HTTP status stands for, when Claude Code named none.
fn kind_of_status(status: i64) -> &'static str {
    match status {
        401 => "authentication_failed",
        402 => "billing_error",
        404 => "model_not_found",
        529 => "overloaded",
        500.. => "server_error",
        _ => "invalid_request",
    }
}

/// The step failure for a turn that ended because a model call failed for another reason than a limit
/// (#2672): the sign-in, the account, its billing, the model or Claude's servers. Claude Code reports
/// these as `success` with `is_error`. `call_error` is what it named the turn's last main-loop call's
/// error. `None` when neither it nor the result's HTTP status says what failed.
pub fn call_failure(agent_id: &str, m: &Value, call_error: Option<&str>) -> Option<OrreryError> {
    if text_of(m.get("subtype")) != Some("success") || m.get("is_error") != Some(&Value::Bool(true)) {
        return None;
    }
    let status = number_of(m.get("api_error_status"))
        .filter(|status| status.fract() == 0.0 && (400.0..600.0).contains(status))
        .map(|status| status as i64);
    // A 403 is the account's: Claude Code calls it a failed sign-in, and signing in again does not help.
    let named = call_error
        .and_then(call_failure_words)
        .or_else(|| call_failure_words(kind_of_status(status?)))?;
    let (reason, what, next) = if status == Some(403) && matches!(named.0, "sign-in" | "request") {
        (
            "account",
            "Claude does not let this account or organization in",
            CHECK_ACCOUNT,
        )
    } else {
        named
    };
    let http = status.map(|status| format!(" (HTTP {status})")).unwrap_or_default();
    let mut details = JsonObject::new();
    details.insert("agentId".to_owned(), agent_id.into());
    details.insert("reason".to_owned(), reason.into());
    if let Some(status) = status {
        details.insert("status".to_owned(), status.into());
    }
    let message = format!("agent {agent_id}: {what}{http}, so the step ended. {next}");
    Some(OrreryError::new(ErrorCode::AgentTransport, message).with_details(details))
}

/// The hard caps a session runs under (#1138): the agent's, with a step's lower ones folded in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClaudeSdkCaps {
    pub max_turns: Option<i64>,
    pub max_budget_usd: Option<f64>,
}

fn dollars(n: f64) -> String {
    format!("${}", number::to_fixed(n, if n < 1.0 { 4 } else { 2 }))
}

/// The step failure for a turn that a cap Orrery set ended (#1138): `turn-cap` for Claude Code's
/// `error_max_turns`, `budget-cap` for `error_max_budget_usd`, each with the cap and the usage so
/// far (the prompt's turns, the session's estimated spend). `None` for any other result, and for a
/// cap Orrery did not set.
pub fn cap_failure(agent_id: &str, m: &Value, caps: ClaudeSdkCaps) -> Option<OrreryError> {
    let turns = count_of(m.get("num_turns")).unwrap_or(0.0);
    let spent = cost_of(m);
    let failure = |reason: &str, cap: (&str, Value), turns: f64, message: String| {
        let mut details = JsonObject::new();
        details.insert("agentId".to_owned(), agent_id.into());
        details.insert("reason".to_owned(), reason.into());
        details.insert(cap.0.to_owned(), cap.1);
        details.insert("turns".to_owned(), json_number(turns));
        if let Some(spent) = spent {
            details.insert("costUsd".to_owned(), json_number(spent));
        }
        Some(OrreryError::new(ErrorCode::AgentCapReached, message).with_details(details))
    };
    match (text_of(m.get("subtype")), caps) {
        (
            Some("error_max_turns"),
            ClaudeSdkCaps {
                max_turns: Some(cap), ..
            },
        ) => {
            let spend = spent.map_or_else(
                || ".".to_owned(),
                |s| format!("; estimated spend so far {}.", dollars(s)),
            );
            failure(
                "turn-cap",
                ("maxTurns", cap.into()),
                // The pinned Claude Code counts the turn it refused to start (2.1.340 reports 3 for
                // a cap of 2 after two model calls), so the turns taken are the cap.
                turns.min(cap as f64),
                format!("agent {agent_id}: Claude reached the turn cap ({cap} turns), so the step ended{spend}"),
            )
        }
        (
            Some("error_max_budget_usd"),
            ClaudeSdkCaps {
                max_budget_usd: Some(cap),
                ..
            },
        ) => {
            let spend = spent.map_or_else(|| ".".to_owned(), |s| format!("; estimated spend {}.", dollars(s)));
            failure(
                "budget-cap",
                ("maxBudgetUsd", json_number(cap)),
                turns,
                format!(
                    "agent {agent_id}: Claude reached the budget cap ({}), so the step ended{spend}",
                    dollars(cap)
                ),
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use orrery_base::describe_error;
    use orrery_js::json::{parse, to_value};

    use super::*;
    use crate::testing::answer;

    #[test]
    fn says_what_the_typescript_says() {
        orrery_vectors::load("claude/usage.limits").check(|case| {
            let info = parse(&case.input).unwrap();
            let info = Some(&info).filter(|i| !i.is_null());
            answer(Some(json!({
                "type": limit_type(info),
                "name": limit_name(info),
                "resets": reset_time(info.and_then(|i| i.get("resetsAt"))),
                "notice": info.and_then(rate_limit_notice).map(|n| to_value(&n)),
            })))
        });
        orrery_vectors::load("claude/usage.update").check(|case| {
            let input = parse(&case.input).unwrap();
            let sample = input.get("sample").map(|s| CallSample {
                usage: s["usage"].clone(),
                model: s["model"].as_str().unwrap().to_owned(),
            });
            answer(usage_update(&input["result"], sample.as_ref()).map(|u| to_value(&u)))
        });
        orrery_vectors::load("claude/usage.call").check(|case| {
            let input = parse(&case.input).unwrap();
            let failure = call_failure("claude", &input["result"], input["error"].as_str());
            let failure = failure.map(|e| to_value(&describe_error(&e)));
            answer(Some(json!({ "failure": failure })))
        });
        orrery_vectors::load("claude/usage.failure").check(|case| {
            let input = parse(&case.input).unwrap();
            let evidence = LimitEvidence {
                rate_limit: input.get("rateLimit"),
                rate_limited_call: input["rateLimitedCall"] == true,
                rejected_in_turn: input["rejectedInTurn"] == true,
                now: 1_767_225_600_000,
            };
            let limit = usage_limit_failure("claude", &input["result"], evidence);
            let caps = ClaudeSdkCaps {
                max_turns: input["caps"]["maxTurns"].as_i64(),
                max_budget_usd: input["caps"]["maxBudgetUsd"].as_f64(),
            };
            let cap = cap_failure("claude", &input["result"], caps);
            let told = |e: Option<OrreryError>| e.map(|e| to_value(&describe_error(&e)));
            answer(Some(json!({ "limit": told(limit), "cap": told(cap) })))
        });
    }
}
