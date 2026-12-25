//! A step tells its session when the task it hands over holds a value the run protects: a delegating
//! session uses that to have the worker protect the task too, or not send it. From
//! packages/engine/test/sensitive-turn-363.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::json;
use orrery_contracts::agents::TurnContext;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::sessions::{Sessions, assert_completed, end_turn, engine, session};

const SECRET: &str = "launch-secret-363";

/// The turn that a step with this prompt is run with.
async fn turn_for(prompt: &str) -> Rc<TurnContext> {
    let source = format!(
        r#"
id: deploy
name: deploy
version: "1"
inputSchema:
  fields:
    token: {{ type: string, sensitive: true }}
    target: {{ type: string }}
start: s
nodes:
  s: {{ type: start }}
  work: {{ type: agent, agent: fake, prompt: {} }}
  e: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: e }}]
"#,
        json!(prompt)
    );
    let turns = Rc::new(RefCell::new(Vec::new()));
    let given = turns.clone();
    let sessions = Sessions::new(move |options, n| {
        let mut session = session(options, n);
        let given = given.clone();
        session.on_prompt = Some(Box::new(move |_, options| {
            given.borrow_mut().extend(options.turn);
            Box::pin(async { end_turn() })
        }));
        Ok(session)
    });
    let agents = json!([{ "id": "fake", "command": "x", "roles": ["builder"] }]);
    let engine = engine(&source, agents, &sessions, |_| {});
    let state = engine
        .start_and_run("deploy", json!({ "token": SECRET, "target": "prod" }))
        .await;
    assert_completed(&state);
    let mut turns = turns.take();
    assert_eq!(turns.len(), 1);
    turns.remove(0)
}

#[test]
fn a_turn_is_marked_sensitive_when_its_task_holds_a_sensitive_launch_input() {
    local(async {
        let turn = turn_for("deploy {{ vars.target }} with {{ vars.token }}").await;
        assert!(turn.task.contains(SECRET), "{}", turn.task);
        assert!(turn.sensitive);
        // The original value on its own, so a worker can redact it apart from the task around it.
        assert_eq!(turn.protected_values, Some(vec![SECRET.to_owned()]));
    });
}

#[test]
fn a_turn_is_not_marked_when_its_task_holds_only_ordinary_inputs() {
    local(async {
        let turn = turn_for("deploy {{ vars.target }}").await;
        assert_eq!(turn.task, "deploy prod");
        assert!(!turn.sensitive);
        assert_eq!(turn.protected_values, None);
    });
}
