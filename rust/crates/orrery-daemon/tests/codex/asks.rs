//! Codex's asks through Orrery's policy (#1159). Under `on-request`, Codex asks before each command
//! the model wants to run outside the sandbox:
//!
//! - each ask reaches Orrery's answerer with Codex's reason and directory, and an accepted command
//!   asks again on the next identical call and in a new thread (Codex stored no grant);
//! - a declined command does not run.
//!
//! From packages/cli/test/codex-app-server-asks-real-1159.test.ts.

use std::rc::Rc;
use std::time::Duration;

use orrery_contracts::acp::{RequestPermissionRequest, StopReason};
use orrery_contracts::agents::{AgentSession, AskPermission, SteerOptions, SteerOutcome, SteerResult};
use orrery_js::json::json;
use orrery_js::regexp;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::callbacks::{Seen, answering, answering_with_note};
use crate::support::model::{Step, script, shell};
use crate::support::{Place, assert_contains, open, prompt, real, within};

/// A command the model asks to run outside the sandbox, which Codex asks about under `on-request`.
fn escalated(cmd: &str) -> Step {
    Step::tool(
        "exec_command",
        json!({ "cmd": cmd, "sandbox_permissions": "require_escalated", "justification": "Orrery's ask bridge test" }),
    )
}

async fn session(place: &Place, ask: AskPermission) -> Rc<dyn AgentSession> {
    let mut options = place.options();
    options.agent = place.agent(json!({ "permissions": { "default": "ask" } }));
    options.ask_permission = Some(ask);
    open(options).await
}

fn commands(asked: &Seen<RequestPermissionRequest>) -> Vec<String> {
    let asked = asked.all();
    let calls = asked.iter().map(|request| &request.tool_call);
    calls
        .filter(|call| call.kind() == Some("execute"))
        .map(|call| {
            let command = call.raw_input().and_then(|input| input["command"].as_str());
            command.expect("a command").to_owned()
        })
        .collect()
}

/// The first request that says `text`, and how many went before it.
fn first_saying(place: &Place, text: &str) -> (usize, String) {
    let requests = place.model.requests.borrow();
    let mut numbered = requests.iter().enumerate();
    let (before, request) = numbered
        .find(|(_, request)| request.contains(text))
        .expect("a request that says it");
    (before, request.clone())
}

#[test]
fn asks_for_every_command_again_for_the_same_command_and_in_a_new_thread() {
    real(180, async {
        let place = Place::new().await;
        let (accept, asked) = answering(|_| "accept");
        let first = session(&place, accept).await;
        let twice = script(&[escalated("touch asked.txt"), escalated("touch asked.txt")]);
        assert_eq!(prompt(&first, &twice).await.stop_reason, StopReason::EndTurn);
        first.close().await.expect("a close");
        assert!(place.exists("work/asked.txt"));
        let ran = commands(&asked);
        assert_eq!(ran.len(), 2);
        assert_contains(&ran[0], "touch asked.txt");
        assert_eq!(ran[1], ran[0]);
        let request = asked.all()[0].clone();
        assert_includes(&request.tool_call.raw_input(), json!({ "cwd": place.path("work") }));
        let offered: Vec<_> = request.options.iter().map(|option| &option.option_id).collect();
        assert_eq!(offered, ["accept", "decline"]);

        // A new thread on the same Codex home asks again.
        let (accept, asked) = answering(|_| "accept");
        let second = session(&place, accept).await;
        prompt(&second, &script(&[escalated("touch asked.txt")])).await;
        second.close().await.expect("a close");
        assert_eq!(commands(&asked), [ran[0].as_str()]);
        // And Codex's own config holds no rule or grant Orrery's answers made.
        let config = place.read("codex-home/config.toml");
        assert!(!regexp!("prefix_rule|trust_level|allow").test(&config), "{config}");
    });
}

#[test]
fn does_not_run_a_command_orrery_declines() {
    real(120, async {
        let place = Place::new().await;
        let (decline, asked) = answering(|_| "decline");
        let session = session(&place, decline).await;
        prompt(&session, &script(&[escalated("touch declined.txt")])).await;
        session.close().await.expect("a close");
        assert_eq!(commands(&asked).len(), 1);
        assert!(!place.exists("work/declined.txt"));
    });
}

/// #1174
#[test]
fn tells_the_model_why_a_person_declined_a_command() {
    const NOTE: &str = "orrery-1174: use the fixture, not the shared box";
    real(120, async {
        let place = Place::new().await;
        let session = session(&place, answering_with_note("decline", NOTE)).await;
        place.model.requests.borrow_mut().clear();
        prompt(&session, &script(&[escalated("touch declined.txt")])).await;
        // The reason reaches the model in the declined turn if Codex takes the steer before the turn
        // ends, and with the next prompt if not: either way after the declined command.
        prompt(&session, &script(&[])).await;
        session.close().await.expect("a close");
        assert!(!place.exists("work/declined.txt"));
        let (before, request) = first_saying(&place, NOTE);
        assert!(before > 0);
        assert_contains(&request, "A person declined");
    });
}

/// #1174
#[test]
fn hands_a_persons_guidance_to_the_running_turn_before_it_ends() {
    const GUIDANCE: &str = "orrery-1174: keep the change small";
    real(120, async {
        let place = Place::new().await;
        let (accept, _) = answering(|_| "accept");
        let session = session(&place, accept).await;
        place.model.requests.borrow_mut().clear();
        // A command inside the sandbox runs without an ask and keeps the turn going for a while.
        let sleeping = script(&[shell("sleep 4")]);
        let turn = prompt(&session, &sleeping);
        let steering = async {
            // The model asked for the command: the turn is running it now.
            within(30, || !place.model.requests.borrow().is_empty()).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let steering = session.steering().expect("a session that can be steered");
            steering.steer(GUIDANCE, SteerOptions::default()).await
        };
        let (turn, steered) = tokio::join!(turn, steering);
        assert_eq!(
            steered.expect("an answer"),
            SteerResult {
                outcome: SteerOutcome::Steered,
                reason: None,
            }
        );
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        session.close().await.expect("a close");
        // The model saw the guidance within the same turn, marked as a person's.
        let (before, request) = first_saying(&place, GUIDANCE);
        assert!(before > 0);
        assert_contains(&request, "A person sent you this guidance");
    });
}
