//! Usage and subscription limits on the Claude Agent SDK route (#1127). From
//! packages/agents/test/claude-sdk-usage-1127.test.ts.

use orrery_base::json;
use orrery_claude::usage::{limit_name, rate_limit_notice, reset_time};
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::summarize_update;
use orrery_js::json::{from_value, to_value};
use pretty_assertions::assert_eq;

/// 1795000000 s since the epoch.
const RESETS: &str = "2026-11-18T11:06:40.000Z";

#[cfg(unix)]
mod session {
    use std::cell::Cell;
    use std::rc::Rc;

    use orrery_base::{Clock, ErrorCode, OrreryError};
    use orrery_contracts::acp::StopReason;
    use orrery_contracts::agents::{AgentSession, SessionUpdateEvent};
    use pretty_assertions::assert_eq;
    use serde_json::Value;

    use super::*;
    use crate::stand::{Heard, Stand, answer, fails_as, shown, stand, turn};

    const CLI_TEXT: &str = "SENTINEL-1127-cli-text";
    const CALL_TEXT: &str = "SENTINEL-2672-cli-text";
    const RESETS_MS: i64 = 1_795_000_000_000;

    struct SetClock(Cell<i64>);

    impl Clock for SetClock {
        fn now(&self) -> i64 {
            self.0.get()
        }
    }

    /// Before RESETS, so a reached limit is still current.
    async fn open_before(s: &Stand) -> (Rc<dyn AgentSession>, Rc<SetClock>) {
        let clock = Rc::new(SetClock(Cell::new(RESETS_MS - 60_000)));
        let session = s.open_with(&[], |o| o.clock = clock.clone()).await;
        (session, clock)
    }

    fn updates(heard: &Heard, kind: &str) -> Vec<(Value, SessionUpdateEvent)> {
        let events = heard.events().into_iter().map(|event| (to_value(&event.raw), event));
        events.filter(|(raw, _)| raw["sessionUpdate"] == kind).collect()
    }

    async fn failed(session: &Rc<dyn AgentSession>, prompt: &str, code: ErrorCode) -> OrreryError {
        let error = fails_as(turn(session, prompt).await, code, "");
        assert!(!shown(&error).contains(CLI_TEXT), "{error:?}");
        error
    }

    #[test]
    fn reports_each_turns_context_tokens_and_estimated_cost_as_a_usage_update() {
        stand(async |s| {
            let session = s.open(&[]).await;
            let heard = Heard::of(&session);
            assert_eq!(turn(&session, "usage").await.unwrap().stop_reason, StopReason::EndTurn);
            let usage = updates(&heard, "usage_update");
            let (raw, event) = &usage[0];
            assert_eq!(
                *raw,
                json!({
                    "sessionUpdate": "usage_update",
                    // The last main-loop call: input, cache reads and writes, and output.
                    "used": 32_000,
                    "size": 200_000,
                    "cost": { "amount": 0.4249, "currency": "USD" },
                    "_meta": {
                        "orrery": {
                            "tokens": { "input": 1200, "output": 300, "cacheRead": 30000, "cacheCreation": 500 },
                            "costIsEstimate": true,
                        },
                    },
                })
            );
            // What the run's event log keeps: the cost as a number too, which a spend cap counts (#1402).
            assert_eq!(
                to_value(&event.summary),
                json!({
                    "kind": "usage_update",
                    "text": "32,000 of 200,000 context tokens used · ~$0.42 so far (estimate)",
                    "cost": { "amount": 0.4249, "currency": "USD" },
                    // Every input token, cached ones included (#345).
                    "tokens": { "input": 31_700, "cachedInput": 30_000, "cacheWrite": 500, "output": 300 },
                })
            );
            // A turn with no model window reported (the stand-in's other turns) adds no usage line.
            turn(&session, "hello").await.unwrap();
            assert_eq!(updates(&heard, "usage_update").len(), usage.len());
        });
    }

    #[test]
    fn measures_only_a_sample_from_this_turn_against_that_calls_own_models_window() {
        stand(async |s| {
            let window = |context_window: i64| {
                json!({
                    "inputTokens": 10,
                    "outputTokens": 5,
                    "cacheReadInputTokens": 1,
                    "cacheCreationInputTokens": 2,
                    "webSearchRequests": 0,
                    "costUSD": 0.005,
                    "contextWindow": context_window,
                    "maxOutputTokens": 32000,
                })
            };
            let session = s.open(&[]).await;
            let heard = Heard::of(&session);
            let usages = || updates(&heard, "usage_update");
            let uses = async |usage: Value| turn(&session, &format!("usagejson {usage}")).await.unwrap();
            turn(&session, "usage").await.unwrap();
            assert_eq!(usages().len(), 1);
            // A later turn with no main-loop call of its own reports no context, not the previous turn's.
            uses(json!({ "model": null, "modelUsage": { "claude-stand-in": window(200_000) } })).await;
            assert_eq!(usages().len(), 1);
            // Several models: the window is the calling model's, not the largest; totals cover all of them.
            let several = json!({ "claude-a": window(200_000), "claude-b": window(1_000_000) });
            uses(json!({ "model": "claude-a", "modelUsage": several })).await;
            assert_eq!(usages().len(), 2);
            let (raw, _) = &usages()[1];
            assert_eq!((&raw["used"], &raw["size"]), (&json!(15), &json!(200_000)));
            assert_eq!(
                raw["_meta"]["orrery"]["tokens"],
                json!({ "input": 20, "output": 10, "cacheRead": 2, "cacheCreation": 4 })
            );
            // A call whose model the result has no window for is not measured against another's.
            uses(json!({ "model": "claude-c", "modelUsage": { "claude-b": window(1_000_000) } })).await;
            assert_eq!(usages().len(), 2);
        });
    }

    #[test]
    fn turns_a_near_limit_into_a_notice_with_the_reset_time() {
        stand(async |s| {
            let session = s.open(&[]).await;
            let heard = Heard::of(&session);
            let near = turn(&session, "usage 0.85").await.unwrap();
            assert_eq!(near.stop_reason, StopReason::EndTurn);
            let (raw, event) = &updates(&heard, "notice")[0];
            assert_eq!(raw["severity"], "warning");
            assert_eq!(
                raw["title"],
                "Claude is close to the 5-hour limit of its subscription (85% used)"
            );
            let limit = &raw["_meta"]["orrery"]["rateLimit"];
            let said = ["status", "type", "resetsAt"].map(|name| limit[name].clone());
            assert_eq!(said, ["allowed_warning", "five_hour", RESETS]);
            assert_eq!(
                event.summary.text.as_deref(),
                Some(&*format!(
                    "Claude is close to the 5-hour limit of its subscription (85% used). It resets at {RESETS}."
                ))
            );
        });
    }

    #[test]
    fn ends_a_step_a_subscription_limit_stopped_with_a_clear_message_and_its_reset_time() {
        stand(async |s| {
            let (session, _) = open_before(s).await;
            let heard = Heard::of(&session);
            let limited = failed(&session, "limit", ErrorCode::AgentTransport).await;
            let said = ["reason", "limit", "resetsAt"].map(|name| limited.detail(name).cloned().unwrap());
            assert_eq!(said, ["usage-limit", "seven_day", RESETS]);
            assert_eq!(
                limited.message(),
                format!(
                    "agent claude-sdk: Claude reached the weekly limit of its subscription, so the step ended. It \
                     resets at {RESETS}; run the step again after that."
                )
            );
            let (notice, _) = &updates(&heard, "notice")[0];
            assert_eq!(notice["severity"], "error");
            assert_eq!(notice["title"], "Claude reached the weekly limit of its subscription");
            // The session stays usable; a turn that goes through says the limit has lifted, so a later failure
            // of another kind is not taken for it.
            assert_eq!(turn(&session, "hello").await.unwrap().stop_reason, StopReason::EndTurn);
            failed(&session, "fail now", ErrorCode::AgentProtocol).await;
        });
    }

    #[test]
    fn says_when_claude_code_gave_no_reset_time_and_tells_an_api_keys_429_apart() {
        stand(async |s| {
            let (session, _) = open_before(s).await;
            let no_reset = failed(&session, "limit none", ErrorCode::AgentTransport).await;
            assert_eq!(no_reset.detail("reason"), Some(&json!("usage-limit")));
            assert_eq!(no_reset.detail("limit"), Some(&json!("seven_day")));
            assert_eq!(no_reset.detail("resetsAt"), None);
            assert!(no_reset.message().contains("did not say when it resets"));
            // Right after it, a failure with no rate-limit evidence of its own is not taken for the limit.
            failed(&session, "fail now", ErrorCode::AgentProtocol).await;

            // A limit type Orrery does not know is not kept: it is just "the usage limit".
            let heard = Heard::of(&session);
            let prompt = "limit 1795000000 SENTINEL_1127_type";
            let unknown = failed(&session, prompt, ErrorCode::AgentTransport).await;
            assert_eq!(unknown.detail("reason"), Some(&json!("usage-limit")));
            assert_eq!(unknown.detail("resetsAt"), Some(&json!(RESETS)));
            assert_eq!(unknown.detail("limit"), None);
            assert!(
                unknown
                    .message()
                    .contains("reached the usage limit of its subscription")
            );
            let (notice, _) = &updates(&heard, "notice")[0];
            let limit = &notice["_meta"]["orrery"]["rateLimit"];
            assert_eq!(
                (&limit["status"], &limit["resetsAt"]),
                (&json!("rejected"), &json!(RESETS))
            );
            assert!(!format!("{}{notice}", shown(&unknown)).contains("SENTINEL_1127_type"));

            let (api, _) = open_before(s).await;
            let throttled = failed(&api, "throttle", ErrorCode::AgentTransport).await;
            assert_eq!(throttled.detail("reason"), Some(&json!("rate-limit")));
            assert!(throttled.message().contains("API rate limit was hit (HTTP 429)"));
        });
    }

    #[test]
    fn says_what_failed_when_a_model_call_failed_in_orrerys_own_words() {
        stand(async |s| {
            let session = s.open(&[]).await;
            // Kind and status as Claude Code 2.1.357 pairs them; with no kind, the status says it.
            for (prompt, reason, words) in [
                ("authentication_failed 401", "sign-in", "sign-in or API key (HTTP 401)"),
                ("authentication_failed 403", "account", "organization in (HTTP 403)"),
                ("billing_error 400", "billing", "no credit left"),
                ("server_error 500", "server", "had a server error (HTTP 500)"),
                ("account_on_hold", "account", "is on hold, so the step ended"),
                ("none 529", "server", "overloaded (HTTP 529)"),
            ] {
                let error = failed(&session, &format!("apierror {prompt}"), ErrorCode::AgentTransport).await;
                assert_eq!(error.detail("reason"), Some(&json!(reason)), "{prompt}");
                assert!(error.message().contains(words), "{}", error.message());
                assert!(!shown(&error).contains(CALL_TEXT), "{error:?}");
            }
            // Neither says: no kind is made up, and the last turn's is not this one's.
            let silent = failed(&session, "apierror none", ErrorCode::AgentProtocol).await;
            assert!(silent.message().contains("did not say which"));
        });
    }

    #[test]
    fn does_not_call_a_failure_a_limit_when_the_limit_lifted_or_expired_within_the_same_turn() {
        stand(async |s| {
            let (session, _) = open_before(s).await;
            // Reached, then allowed again, then the turn fails for another reason.
            let lifted = failed(&session, "flip allowed", ErrorCode::AgentProtocol).await;
            // Reached with a reset already past, then the turn fails for another reason.
            let past = format!("flip {}", (RESETS_MS - 120_000) / 1000);
            let expired = failed(&session, &past, ErrorCode::AgentProtocol).await;
            for error in [lifted, expired] {
                let said = shown(&error);
                assert!(
                    !["HTTP 429", "usage-limit", "rate-limit"]
                        .iter()
                        .any(|word| said.contains(word))
                );
            }
        });
    }

    #[test]
    fn does_not_take_a_reached_limit_whose_reset_has_passed_for_the_reason_a_later_turn_failed() {
        stand(async |s| {
            let (session, clock) = open_before(s).await;
            let _limited = turn(&session, "limit").await;
            clock.0.set(RESETS_MS + 60_000);
            failed(&session, "fail now", ErrorCode::AgentProtocol).await;
        });
    }

    #[test]
    fn keeps_the_sdks_own_entrypoint_orrery_sets_none() {
        stand(async |s| {
            let session = s.open(&[]).await;
            assert_eq!(answer(&session, "env").await["CLAUDE_CODE_ENTRYPOINT"], "sdk-ts");
            // Nor does Orrery's own source name another product's.
            let source = concat!(env!("CARGO_MANIFEST_DIR"), "/src/launch.rs");
            assert!(
                !std::fs::read_to_string(source)
                    .unwrap()
                    .contains("CLAUDE_CODE_ENTRYPOINT")
            );
        });
    }
}

#[test]
fn names_known_limits_and_reads_reset_times_in_seconds_or_milliseconds() {
    let weekly = json!({ "status": "rejected", "rateLimitType": "seven_day_opus" });
    assert_eq!(limit_name(Some(&weekly)), "the weekly Opus limit");
    assert_eq!(limit_name(Some(&json!({ "status": "rejected" }))), "the usage limit");
    assert_eq!(reset_time(Some(&json!(1_795_000_000))).as_deref(), Some(RESETS));
    assert_eq!(reset_time(Some(&json!(1_795_000_000_000_i64))).as_deref(), Some(RESETS));
    assert_eq!(reset_time(None), None);
    assert_eq!(reset_time(Some(&json!(-1))), None);
    let fine = json!({ "status": "allowed", "rateLimitType": "five_hour" });
    assert_eq!(rate_limit_notice(&fine), None);
    let update: SessionUpdate =
        from_value(json!({ "sessionUpdate": "usage_update", "used": 10, "size": 100 })).unwrap();
    assert_eq!(
        to_value(&summarize_update(&update)),
        json!({ "kind": "usage_update", "text": "10 of 100 context tokens used" })
    );
}
