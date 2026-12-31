//! Account status and usage limits (#1164): a model answering as OpenAI does for a login whose usage
//! limit is reached fails the turn with the window and its reset time named, Codex's reported limits
//! reach Orrery, and the next turn runs once the limit allows.
//!
//! From packages/cli/test/codex-app-server-account-real-1164.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_codex::codex_app_server_account::CodexRateLimitWindow;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::PromptOptions;
use orrery_js::date;
use orrery_js::json::json;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::model::{UsageLimit, script};
use crate::support::{Place, assert_contains, failure, open, prompt, real};

#[test]
fn fails_a_turn_on_the_usage_limit_with_the_window_and_reset_time_then_runs_once_it_allows() {
    real(120, async {
        let place = Place::new().await;
        // One attempt, so the 429 is the turn's answer.
        place.configure(&[], &["request_max_retries = 0", "stream_max_retries = 0"]);
        let accounts = Rc::new(Cell::new(0));
        let limits = Rc::new(RefCell::new(Vec::new()));
        let mut options = place.options();
        let (reported, kept) = (accounts.clone(), limits.clone());
        options.on_account = Some(Rc::new(move |_| reported.set(reported.get() + 1)));
        options.on_rate_limits = Some(Rc::new(move |limits| kept.borrow_mut().push(limits.cloned())));
        let session = open(options).await;
        assert_eq!(accounts.get(), 1);

        let resets_at = date::now() / 1000 + 3_600;
        place.model.usage_limit.set(Some(UsageLimit {
            used_percent: 100,
            window_minutes: 300,
            resets_at,
        }));
        let options = PromptOptions {
            timeout_ms: Some(60_000),
            ..PromptOptions::default()
        };
        let error = failure(session.prompt(script(&[]).into(), options).await);
        assert_contains(
            error.message(),
            &format!(
                "the usage limit of its login is reached: the 5-hour window is 100% used and resets at {}",
                date::to_iso_string(resets_at * 1000)
            ),
        );
        assert_includes(&error.details(), json!({ "reason": "codex-usage-limit" }));
        let last = limits.borrow().last().cloned().flatten().expect("limits");
        assert_eq!(
            last.primary,
            Some(CodexRateLimitWindow {
                used_percent: 100.0,
                window_duration_mins: Some(300.0),
                resets_at: Some(resets_at as f64),
            })
        );

        place.model.usage_limit.set(None);
        assert_eq!(prompt(&session, &script(&[])).await.stop_reason, StopReason::EndTurn);
        session.close().await.expect("a close");
    });
}
