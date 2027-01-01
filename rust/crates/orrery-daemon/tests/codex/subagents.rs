//! Codex subagent threads through Orrery (#1183). With Codex's subagents turned on in the user's own
//! config, the model starts a subagent whose task is a script of its own:
//!
//! - each command the subagent asks about is decided by the same policy as the parent's (a rule
//!   declines without asking, a person is asked otherwise), the ask naming the subagent;
//! - cancelling the parent turn ends the subagent's turn, so what it had still to do never runs; a
//!   command it was already running is let finish by Codex, as the parent's own is (#1299), and then
//!   the session takes no further prompt.
//!
//! From packages/cli/test/codex-app-server-subagents-real-1183.test.ts.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::AbortController;
use orrery_contracts::acp::{RequestPermissionRequest, SessionUpdate, StopReason};
use orrery_contracts::agents::{AgentSession, PromptOptions, SessionUpdateEvent};
use orrery_js::json::{json, stringify};
use orrery_js::regexp::RegExp;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::callbacks::{Seen, answering, titles};
use crate::support::model::{Step, script, shell};
use crate::support::{Place, open, prompt_with, real};

fn escalated(cmd: &str) -> Step {
    let justification = "the subagent's work";
    Step::tool(
        "exec_command",
        json!({ "cmd": cmd, "sandbox_permissions": "require_escalated", "justification": justification }),
    )
}

/// The parent starts a subagent named `worker` on `task`, then waits for it.
fn delegate(task: &[Step]) -> String {
    let spawn = json!({ "message": script(task), "task_name": "worker" });
    script(&[
        Step::tool("spawn_agent", spawn).in_namespace("collaboration"),
        Step::tool("wait_agent", json!({})).in_namespace("collaboration"),
    ])
}

async fn place() -> Place {
    let place = Place::new().await;
    // The user's own choice to let Codex start subagents.
    let subagents = ["[features]", "multi_agent_v2 = true", "[agents]", "enabled = true"];
    place.configure(&[], &subagents);
    place
}

struct Opened {
    session: Rc<dyn AgentSession>,
    asked: Seen<RequestPermissionRequest>,
    updates: Seen<SessionUpdateEvent>,
}

async fn open_with(place: &Place, answer: impl Fn(&RequestPermissionRequest) -> &'static str + 'static) -> Opened {
    let mut options = place.options();
    let rule = json!({ "match": { "kind": "execute", "titlePattern": r"touch ruled\.txt" }, "decision": "deny" });
    options.agent = place.agent(json!({ "permissions": { "rules": [rule], "default": "ask" } }));
    let updates = Seen::new();
    let seen = updates.clone();
    options.on_update = Some(Rc::new(move |event| seen.push(event.clone())));
    let (ask, asked) = answering(answer);
    options.ask_permission = Some(ask);
    Opened {
        session: open(options).await,
        asked,
        updates,
    }
}

/// The title of the tool call that `event` starts.
fn started(event: &SessionUpdateEvent) -> Option<&str> {
    match &event.raw {
        SessionUpdate::ToolCall(call) => call.title(),
        _ => None,
    }
}

#[test]
fn decides_the_subagents_asks_by_the_parents_policy_and_names_the_subagent_on_each() {
    real(180, async {
        let place = place().await;
        let opened = open_with(&place, |request| {
            let input = request.tool_call.raw_input().expect("the call's input");
            if stringify(input).contains("allowed.txt") {
                "accept"
            } else {
                "decline"
            }
        })
        .await;
        let task = delegate(&[
            escalated("touch allowed.txt"),
            escalated("touch declined.txt"),
            escalated("touch ruled.txt"),
        ]);
        let options = PromptOptions {
            timeout_ms: Some(90_000),
            ..PromptOptions::default()
        };
        let turn = prompt_with(&opened.session, &task, options).await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        opened.session.close().await.expect("a close");
        // The rule declined one without asking; a person was asked about the other two.
        let expected = [
            r"^/root/worker: .*touch allowed\.txt",
            r"^/root/worker: .*touch declined\.txt",
        ];
        let titles = titles(&opened.asked);
        assert_eq!(titles.len(), expected.len(), "{titles:?}");
        for (title, pattern) in titles.iter().zip(expected) {
            assert!(RegExp::new(pattern, "").expect("a pattern").test(title), "{title}");
        }
        assert_includes(
            &opened.asked.all()[0].tool_call,
            json!({ "_meta": { "orrery": { "subagent": { "path": "/root/worker" } } } }),
        );
        assert!(place.exists("work/allowed.txt"));
        assert!(!place.exists("work/declined.txt"));
        assert!(!place.exists("work/ruled.txt"));
        // The step shows the subagent, and its commands under its name.
        let updates = opened.updates.all();
        let started: Vec<_> = updates.iter().filter_map(started).collect();
        assert!(started.contains(&"Codex subagent /root/worker"), "{started:?}");
        assert!(
            started.iter().any(|title| title.starts_with("/root/worker: ")),
            "{started:?}"
        );
    });
}

#[test]
fn ends_the_subagents_turn_with_a_cancelled_parent_turn_so_its_next_command_never_runs() {
    real(180, async {
        let place = place().await;
        let session = open_with(&place, |_| "accept").await.session;
        let controller = AbortController::new();
        let options = PromptOptions {
            timeout_ms: Some(90_000),
            signal: Some(controller.signal()),
            ..PromptOptions::default()
        };
        // Cancel once the subagent's first command runs; its second is still to come. Codex shows a command
        // before it starts it, and one it never started says nothing about those that run on.
        let running = place.join("work/running.txt");
        let stop_once = session.on_update(Box::new(move |event| {
            if started(event).is_some_and(|title| title.starts_with("/root/worker: ") && title.contains("sleep")) {
                let (controller, running) = (controller.clone(), running.clone());
                orrery_base::spawn(async move {
                    while !running.exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    controller.abort("stop");
                });
            }
        }));
        let task = delegate(&[shell("touch running.txt; sleep 3"), shell("touch late.txt")]);
        let turn = prompt_with(&session, &task, options).await;
        drop(stop_once);
        assert_eq!(turn.stop_reason, StopReason::Cancelled);
        tokio::time::sleep(Duration::from_secs(5)).await;
        // The subagent's turn ended: nothing it had still to do ran.
        assert!(!place.exists("work/late.txt"));
        // Codex lets a command already running finish, as it does the parent's own (#1299): once it
        // reports that, Orrery takes no further prompt on the session.
        let options = PromptOptions {
            timeout_ms: Some(60_000),
            ..PromptOptions::default()
        };
        let refused = session.prompt(script(&[]).into(), options).await;
        let error = refused.expect_err("a refused prompt");
        assert_eq!(error.detail("reason"), Some(&json!("codex-cancel-not-carried-out")));
        session.close().await.expect("a close");
    });
}
