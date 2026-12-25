//! The per-agent retry-offer setting on the Claude Agent SDK route (#1135): the agent's
//! `claudeCode.modelFallbackOffer` wins when set; left out, it is off and a person is asked once, and
//! their answer is remembered in the store, per agent, for every later session. From
//! packages/cli/test/claude-sdk-fallback-offer-1135.test.ts.

use std::rc::Rc;

use orrery_base::{FakeClock, json};
use orrery_claude::refusal_fallback::ClaudeSdkFallbackOfferSetting;
use orrery_claude::refusal_fallback::ClaudeSdkFallbackOfferState::{AskFirst, Off, On};
use orrery_daemon::claude_sdk_fallback_offer::{FALLBACK_OFFER_FILE, claude_sdk_fallback_offer_setting};
use orrery_js::json::parse;
use orrery_model::AgentSpecClaudeCodeModelFallbackOffer as Configured;
use orrery_testkit::{TempWorkspace, local};

const AT: &str = "2026-12-03T04:00:00.000Z";
const AT_MS: i64 = 1_796_270_400_000;

fn configured(
    store: &TempWorkspace,
    agent_id: &str,
    configured: Option<Configured>,
) -> Rc<dyn ClaudeSdkFallbackOfferSetting> {
    let clock = Rc::new(FakeClock::at(AT_MS));
    claude_sdk_fallback_offer_setting(agent_id, configured, store.path().to_str().unwrap(), clock)
}

fn setting(store: &TempWorkspace, agent_id: &str) -> Rc<dyn ClaudeSdkFallbackOfferSetting> {
    configured(store, agent_id, None)
}

#[test]
fn asks_first_by_default_then_remembers_a_persons_answer_per_agent_for_later_sessions_too() {
    local(async {
        let store = TempWorkspace::new();
        assert_eq!(setting(&store, "a").state().await.unwrap(), AskFirst);
        setting(&store, "a").answered(true).await.unwrap();
        assert_eq!(setting(&store, "a").state().await.unwrap(), On);
        assert_eq!(setting(&store, "b").state().await.unwrap(), AskFirst);
        setting(&store, "b").answered(false).await.unwrap();
        assert_eq!(setting(&store, "b").state().await.unwrap(), Off);
        let kept = json!({
            "version": 1,
            "agents": {
                "a": { "asked": true, "enabled": true, "at": AT },
                "b": { "asked": true, "enabled": false, "at": AT },
            },
        });
        assert_eq!(parse(&store.read(FALLBACK_OFFER_FILE)).unwrap(), kept);
    });
}

#[test]
fn publishes_the_file_with_mode_0600_and_leaves_no_staging_file_behind() {
    local(async {
        let store = TempWorkspace::new();
        setting(&store, "a").answered(true).await.unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.join(FALLBACK_OFFER_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(store.list(""), [FALLBACK_OFFER_FILE]);
    });
}

#[test]
fn lets_the_agents_config_win_over_a_remembered_answer() {
    local(async {
        let store = TempWorkspace::new();
        setting(&store, "a").answered(true).await.unwrap();
        let off = configured(&store, "a", Some(Configured::Off));
        assert_eq!(off.state().await.unwrap(), Off);
        setting(&store, "b").answered(false).await.unwrap();
        let on = configured(&store, "b", Some(Configured::On));
        assert_eq!(on.state().await.unwrap(), On);
    });
}

#[test]
fn fails_closed_on_a_file_it_did_not_write_rather_than_read_it_as_no_answer() {
    local(async {
        let store = TempWorkspace::new();
        store.write(FALLBACK_OFFER_FILE, "not json");
        assert!(setting(&store, "a").state().await.is_err());
        for foreign in [r#"{"version":2,"agents":{}}"#, r#"{"version":1}"#, "null"] {
            store.write(FALLBACK_OFFER_FILE, foreign);
            let refused = setting(&store, "a").state().await.unwrap_err();
            assert!(
                refused.message().contains("not a retry-offer settings file"),
                "{refused:?}"
            );
            // Nor is it written over.
            assert!(setting(&store, "a").answered(true).await.is_err());
            assert_eq!(store.read(FALLBACK_OFFER_FILE), foreign);
        }
    });
}
