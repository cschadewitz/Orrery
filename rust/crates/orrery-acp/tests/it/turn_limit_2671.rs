//! A turn at its time limit over ACP (#2671), with an agent that answers `end_turn` even when Orrery has
//! just cancelled it. From packages/agents/test/acp-turn-limit-2671.test.ts.

use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{PromptOptions, TurnResult};
use orrery_testkit::local;
use serde_json::json;

use crate::common::{Here, node_agent, open, options, turn};

fn within(timeout_ms: i64) -> PromptOptions {
    PromptOptions {
        timeout_ms: Some(timeout_ms),
        ..PromptOptions::default()
    }
}

fn ended(turn: TurnResult) -> (StopReason, bool) {
    (turn.stop_reason, turn.timed_out)
}

#[test]
fn counts_a_turn_that_answers_after_its_time_limit_as_cut_off_whatever_it_answers() {
    local(async {
        let agent = node_agent(
            "turn-limit-fixture",
            "turn-limit",
            &[],
            json!({ "cancelGraceMs": 5_000 }),
        );
        let session = open(options(&Here::new(), agent)).await;
        let late = session.prompt("slow".into(), within(100)).await.unwrap();
        assert_eq!(ended(late), (StopReason::Cancelled, true));

        // An answer within the limit, and one to a cancel for another reason, stay the agent's own.
        let quick = session.prompt("quick".into(), within(10_000)).await.unwrap();
        assert_eq!(ended(quick), (StopReason::EndTurn, false));
        let stopped = turn(&session, "slow", within(10_000));
        tokio::task::yield_now().await;
        session.cancel().await.unwrap();
        assert_eq!(ended(stopped.await.unwrap().unwrap()), (StopReason::EndTurn, false));
        session.close().await.unwrap();
    });
}
