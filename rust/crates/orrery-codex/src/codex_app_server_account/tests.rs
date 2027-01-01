//! Account status and usage limits on the Codex app-server route (#1164): reading the account
//! Codex reports, checking and merging usage-limit snapshots, the failure a usage-limit turn
//! ends with, and that no Orrery source calls a login, logout or token method.

use std::path::{Path, PathBuf};

use orrery_js::regexp::RegExp;

use super::*;

const RESET: f64 = 1_795_000_000.0; // 2026-11-17T...Z in unix seconds

fn reset_iso() -> String {
    codex_reset_time(Some(RESET)).unwrap()
}

fn limits() -> CodexRateLimits {
    merge_codex_rate_limits(
        None,
        &json!({
            "limitId": "codex",
            "limitName": null,
            "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": RESET },
            "secondary": { "usedPercent": 40, "windowDurationMins": 10_080, "resetsAt": RESET + 86_400.0 },
            "planType": "plus",
            "rateLimitReachedType": "rate_limit_reached",
        }),
    )
}

fn identity(answer: Value) -> CodexAccountIdentity {
    codex_account_identity(&answer).unwrap()
}

fn chatgpt(user_id: &str, plan: &str) -> CodexAccountIdentity {
    identity(json!({
        "account": { "type": "chatgpt", "planType": plan },
        "userId": user_id,
        "requiresOpenaiAuth": true,
    }))
}

fn failure(info: &str, reported: &[CodexRateLimits]) -> Option<OrreryError> {
    codex_usage_limit_failure("codex", Some(&json!(info)), reported)
}

fn details(error: &OrreryError) -> Value {
    Value::Object(error.details().unwrap().clone())
}

// the account Codex reports

#[test]
fn keeps_the_kind_and_chatgpt_plan_never_the_email_or_workspace() {
    let chatgpt = identity(json!({
        "account": { "type": "chatgpt", "email": "someone@example.com", "planType": "pro", "workspaceName": "Team" },
        "userId": "user-1",
        "requiresOpenaiAuth": true,
    }));
    assert_eq!(
        orrery_js::json::stringify(&chatgpt.status),
        r#"{"kind":"chatgpt","planType":"pro"}"#
    );
    assert_eq!(chatgpt.user_id.as_deref(), Some("user-1"));
    assert!(!chatgpt.signed_out);
    let key = identity(json!({ "account": { "type": "apiKey" }, "userId": null, "requiresOpenaiAuth": true }));
    assert_eq!(
        orrery_js::json::stringify(&key.status),
        r#"{"kind":"apiKey","planType":null}"#
    );
    assert_eq!(key.user_id, None);
    assert!(!key.signed_out);
}

#[test]
fn is_signed_out_only_with_no_account_where_one_is_needed() {
    let none = |needed: bool| identity(json!({ "account": null, "userId": null, "requiresOpenaiAuth": needed }));
    assert!(none(true).signed_out);
    assert!(!none(false).signed_out);
}

#[test]
fn refuses_shapes_it_does_not_know() {
    for answer in [
        json!(null),
        json!({ "account": { "type": "apiKey" } }),
        json!({ "account": { "type": "sso" }, "requiresOpenaiAuth": true }),
        json!({ "account": { "type": "none" }, "requiresOpenaiAuth": true }),
        json!({ "account": { "type": "chatgpt", "planType": 3 }, "requiresOpenaiAuth": true }),
        json!({ "account": null, "userId": 7, "requiresOpenaiAuth": true }),
        json!({ "requiresOpenaiAuth": true }),
    ] {
        assert!(codex_account_identity(&answer).is_none(), "{answer}");
    }
}

#[test]
fn is_the_same_account_only_with_the_same_kind_and_a_matching_user_id() {
    let a = chatgpt("u1", "pro");
    let key = identity(json!({ "account": { "type": "apiKey" }, "userId": "u1", "requiresOpenaiAuth": true }));
    assert_eq!(
        codex_account_continuity(&a, &chatgpt("u1", "plus")),
        CodexAccountContinuity::Same
    );
    assert_eq!(
        codex_account_continuity(&a, &chatgpt("u2", "pro")),
        CodexAccountContinuity::Different
    );
    assert_eq!(codex_account_continuity(&a, &key), CodexAccountContinuity::Different);
}

#[test]
fn does_not_claim_the_same_account_when_codex_reports_no_user_id() {
    let key = identity(json!({ "account": { "type": "apiKey" }, "userId": null, "requiresOpenaiAuth": true }));
    let chatgpt = chatgpt("u1", "pro");
    let anonymous = CodexAccountIdentity {
        user_id: None,
        ..chatgpt.clone()
    };
    for (now, then) in [(&key, &key), (&chatgpt, &anonymous), (&anonymous, &chatgpt)] {
        assert_eq!(
            codex_account_continuity(now, then),
            CodexAccountContinuity::Unverifiable
        );
    }
    // another kind of login is another account, id or not
    assert_eq!(
        codex_account_continuity(&key, &anonymous),
        CodexAccountContinuity::Different
    );
}

// usage limits

#[test]
fn checks_the_fields_orrery_reads() {
    let problem = |snapshot: Value| codex_rate_limits_problem(&snapshot);
    assert_eq!(problem(json!({ "primary": null, "secondary": null })), None);
    assert!(problem(json!(null)).unwrap().contains("not an object"));
    assert!(
        problem(json!({ "primary": { "usedPercent": "100" } }))
            .unwrap()
            .contains("primary usage-limit window")
    );
    assert!(
        problem(json!({ "secondary": { "usedPercent": 1, "resetsAt": "soon" } }))
            .unwrap()
            .contains("secondary")
    );
    assert!(problem(json!({ "planType": 1 })).unwrap().contains("planType"));
}

#[test]
fn merges_a_sparse_update_into_what_was_known() {
    let limits = limits();
    let merged = merge_codex_rate_limits(
        Some(&limits),
        &json!({
            "limitId": null,
            "limitName": null,
            "primary": { "usedPercent": 50, "windowDurationMins": null, "resetsAt": null },
            "secondary": null,
            "planType": null,
            "rateLimitReachedType": null,
        }),
    );
    let primary = Some(CodexRateLimitWindow {
        used_percent: 50.0,
        window_duration_mins: None,
        resets_at: None,
    });
    assert_eq!(merged, CodexRateLimits { primary, ..limits });
}

#[test]
fn names_the_window_that_ran_out_and_its_reset_time_on_a_usage_limit_failure() {
    let error = failure("usageLimitExceeded", &[limits()]).unwrap();
    assert_eq!(
        error.message(),
        format!(
            "agent codex: Codex stopped the turn because the usage limit of its login is reached: the 5-hour window \
             is 100% used and resets at {}.",
            reset_iso()
        )
    );
    assert_eq!(
        details(&error),
        json!({
            "agentId": "codex",
            "reason": "codex-usage-limit",
            "window": { "durationMins": 300, "usedPercent": 100, "resetsAt": reset_iso() },
        })
    );
    let weekly = merge_codex_rate_limits(
        None,
        &json!({ "primary": { "usedPercent": 100, "windowDurationMins": 10_080, "resetsAt": null } }),
    );
    assert!(failure("rateLimitExceeded", &[weekly]).unwrap().message().contains(
        "the rate limit of its login is reached: the weekly window is 100% used, and Codex reported no reset time."
    ));
    let none = failure("usageLimitExceeded", &[]).unwrap();
    assert!(
        none.message()
            .contains("Codex reported no single window at its limit for this turn")
    );
    assert_eq!(
        details(&none),
        json!({ "agentId": "codex", "reason": "codex-usage-limit", "window": null })
    );
    assert!(failure("contextWindowExceeded", &[limits()]).is_none());
}

#[test]
fn names_no_window_when_the_evidence_names_more_than_one_across_buckets_too() {
    let other = |used: u32| {
        merge_codex_rate_limits(
            None,
            &json!({
                "limitId": "codex_other",
                "primary": { "usedPercent": used, "windowDurationMins": 60, "resetsAt": RESET },
            }),
        )
    };
    let both = failure("usageLimitExceeded", &[limits(), other(100)]).unwrap();
    assert!(
        both.message()
            .contains("Codex reported no single window at its limit for this turn")
    );
    assert_eq!(both.detail("window"), Some(&Value::Null));
    // a bucket with no window at its limit adds nothing
    assert!(
        failure("usageLimitExceeded", &[limits(), other(10)])
            .unwrap()
            .message()
            .contains("the 5-hour window is 100% used")
    );
}

#[test]
fn keeps_a_snapshot_apart_from_another_buckets() {
    let other = merge_codex_rate_limits(
        Some(&limits()),
        &json!({
            "limitId": "codex_other",
            "primary": { "usedPercent": 5, "windowDurationMins": 60, "resetsAt": null },
        }),
    );
    assert_eq!(
        orrery_js::json::to_value(&other),
        json!({
            "limitId": "codex_other",
            "limitName": null,
            "primary": { "usedPercent": 5, "windowDurationMins": 60, "resetsAt": null },
            "secondary": null,
            "planType": null,
            "rateLimitReachedType": null,
        })
    );
}

#[test]
fn leaves_out_a_reset_time_no_date_can_hold_and_keeps_the_reason() {
    assert_eq!(codex_reset_time(Some(1e20)), None);
    assert_eq!(codex_reset_time(None), None);
    assert_eq!(
        codex_reset_time(Some(RESET)).as_deref(),
        Some("2026-11-18T11:06:40.000Z")
    );
    let far = merge_codex_rate_limits(
        None,
        &json!({ "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": 1e20 } }),
    );
    let error = failure("usageLimitExceeded", &[far]).unwrap();
    assert!(
        error
            .message()
            .contains("the 5-hour window is 100% used, and Codex reported no reset time.")
    );
    assert_eq!(
        details(&error),
        json!({
            "agentId": "codex",
            "reason": "codex-usage-limit",
            "window": { "durationMins": 300, "usedPercent": 100, "resetsAt": null },
        })
    );
}

#[test]
fn names_each_window_as_a_person_says_it_for_the_agents_usage_limits() {
    let other = merge_codex_rate_limits(
        None,
        &json!({
            "limitId": "codex_other",
            "primary": { "usedPercent": 12.5, "windowDurationMins": 90, "resetsAt": null },
            "secondary": { "usedPercent": 1, "windowDurationMins": 2_880, "resetsAt": null },
        }),
    );
    assert_eq!(
        orrery_js::json::stringify(&codex_agent_usage_limits(
            [&limits(), &other],
            "2026-11-17T00:00:00.000Z"
        )),
        concat!(
            r#"{"observedAt":"2026-11-17T00:00:00.000Z","plan":"plus","windows":["#,
            r#"{"name":"5-hour window","usedPercent":100,"windowDurationMins":300,"resetsAt":"2026-11-18T11:06:40.000Z"},"#,
            r#"{"name":"weekly window","usedPercent":40,"windowDurationMins":10080,"resetsAt":"2026-11-19T11:06:40.000Z"},"#,
            r#"{"name":"codex_other 90-minute window","usedPercent":12.5,"windowDurationMins":90,"resetsAt":null},"#,
            r#"{"name":"codex_other 2-day window","usedPercent":1,"windowDurationMins":2880,"resetsAt":null}]}"#
        )
    );
}

// Orrery's own sign-in

/// The sources of the app-server route, without their tests.
fn route_sources() -> Vec<PathBuf> {
    fn collect(dir: &Path, all: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if path.is_dir() && name != "tests" {
                collect(&path, all);
            } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                all.push(path);
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    collect(&src, &mut all);
    let ours = |path: &PathBuf| {
        let first = path.strip_prefix(&src).unwrap().iter().next().unwrap();
        first.to_str().unwrap().starts_with("codex_app_server")
    };
    all.retain(ours);
    all
}

#[test]
fn is_never_attempted_no_source_calls_a_login_logout_or_token_method() {
    let files = route_sources();
    assert!(
        files
            .iter()
            .any(|path| path.ends_with("codex_app_server_session/handshake.rs"))
    );
    for path in files {
        // the code, without its comments (which name what Orrery never calls)
        let text = std::fs::read_to_string(&path).unwrap();
        let text = RegExp::new(r"^\s*\/\/.*$", "gm").unwrap().replace(&text, "");
        for method in [
            // a method name in a string: a request Orrery could send
            r#""account\/(login|logout)"#,
            r#""(getAuthStatus|account\/gatewayOAuth|mcpServer\/oauth)"#,
            r#"refreshToken"?\s*:"#,
            r"refresh_token\s*:",
            r"auth\.json",
        ] {
            let found = RegExp::new(method, "").unwrap().test(&text);
            assert!(!found, "{} has {method}", path.display());
        }
    }
}
