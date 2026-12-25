//! coordinator-answers-1889.test.ts, what needs a daemon: a gate answered on the coordinator's card is the
//! person's own answer, and one answered elsewhere first is not answered again (#1889). What needs no daemon
//! is in ../calls/answers.rs.

use orrery_base::{Json, json};
use orrery_core::workflow::parse_workflow;
use orrery_js::json::to_value;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::daemon::Parts;
use crate::fixture::Fixture;
use crate::scripted::{call, say};
use crate::support::{assert_includes, coordinator_on};
use crate::workflow_drafts::{Talk, knowing};

const ASKED: &str = r#"
id: asked
name: asked
start: s
nodes:
  s: { type: start }
  write: { type: agent, agent: builder, prompt: "write it" }
  e: { type: end }
edges: [{ from: s, to: write }, { from: write, to: e }]
"#;
const RUN: &str = "run-ask";

/// The agent's answer to the run's decision.
fn gate_answer() -> Json {
    json!({
        "decision": {
            "lifetime": "durable",
            "runId": RUN,
            "stepRunId": "s-ask",
            "requestId": "hi-ask",
            "optionId": "approve",
            "resume": false,
        },
    })
}

/// A store with a run parked on a decision its agent step asked (not a pinned workflow gate, which the
/// fixture's legacy runs cannot list under token authentication): the input the coordinator answers.
async fn parked_run() -> Fixture {
    let f = knowing(ASKED, |events| events);
    let workflow = parse_workflow(ASKED, "<inline>").unwrap();
    let created = json!({
        "workflowId": workflow.id,
        "workflowVersion": workflow.version,
        "workspace": { "hostId": "local", "cwd": "/workspace/orrery", "repo": "orrery", "branch": "main" },
        "vars": {},
        "workItemId": "wi-3",
    });
    let asked = json!({
        "stepRunId": "s-ask",
        "requestId": "hi-ask",
        "kind": "decision",
        "question": "Ship the rollout?",
        "options": [
            { "id": "approve", "label": "Approve and ship" },
            { "id": "hold", "label": "Hold for now", "consequence": PARKED },
        ],
        "context": {},
    });
    let scheduled = json!({ "stepRunId": "s-ask", "nodeId": "write", "nodeType": "agent", "attempt": 1 });
    let waiting = json!({ "stepRunId": "s-ask", "on": "human-input", "detail": "hi-ask" });
    for (kind, payload) in [
        ("run.created", created),
        ("run.started", json!({})),
        ("step.scheduled", scheduled),
        ("step.started", json!({ "stepRunId": "s-ask", "inputArtifactIds": [] })),
        ("human.requested", asked),
        ("step.waiting", waiting),
        ("run.paused", json!({ "reason": "human input" })),
    ] {
        f.append(kind, RUN, payload).await;
    }
    f
}

const PARKED: &str = "The rollout stays parked until someone answers again.";

/// A thread whose agent answers the decision, then takes note.
async fn answering() -> Talk {
    let turns = vec![
        vec![call("respond_to_approval", gate_answer()), say("Proposed.")],
        vec![say("Noted.")],
    ];
    Talk::over(Parts::over(parked_run().await), turns).await
}

/// The payload of each answer the run was given.
async fn answered(s: &Talk) -> Vec<Json> {
    let events = s.on.daemon.fixture.stores.events.read(RUN).await.unwrap();
    let events = events.iter().map(to_value);
    let answers = events.filter(|event| event["type"] == "human.answered");
    answers.map(|mut event| event["payload"].take()).collect()
}

fn second_prompt(s: &Talk) -> String {
    s.script.record(0).prompts.borrow()[1].clone()
}

#[test]
fn a_gate_answered_on_the_card_is_the_persons_own_answer_with_the_approver_and_via() {
    local(async {
        let _on = coordinator_on();
        let s = answering().await;
        s.turn("approve the rollout gate").await;
        let action = s.actions().await.remove(0);
        // The card's material: the agent's exact answer, and the input as Attention shows it.
        assert_includes(
            &action,
            json!({
                "tool": "respond_to_approval",
                "status": "proposed",
                "args": {
                    "decision": gate_answer()["decision"],
                    "pending": {
                        "inputId": "hi-ask",
                        "kind": "decision",
                        "question": "Ship the rollout?",
                        "options": [
                            { "id": "approve", "label": "Approve and ship" },
                            { "id": "hold", "label": "Hold for now", "consequence": PARKED },
                        ],
                        "artifactIds": [],
                        "attention": "orrery://gate/hi-ask",
                        "suggested": {
                            "by": "coordinator",
                            "optionId": "approve",
                            "optionLabel": "Approve and ship",
                        },
                    },
                },
            }),
        );
        assert_eq!(answered(&s).await, Vec::<Json>::new());

        let decided = s.approve(&action.id).await;
        assert_includes(
            &decided,
            json!({ "status": "executed", "outcome": "ok", "decidedBy": "laptop" }),
        );
        let via = json!({ "coordinator": s.thread, "action": action.id });
        let answers = answered(&s).await;
        assert_eq!(answers.len(), 1);
        assert_includes(
            &answers[0],
            json!({
                "requestId": "hi-ask",
                "answer": "approve",
                "actor": { "principalId": "laptop", "via": via },
            }),
        );
        let audited = to_value(&*s.on.daemon.audit.records.borrow());
        let mut audited = audited.as_array().unwrap().iter();
        let answer = audited.find(|record| {
            record["operation"] == "operator.answer"
                && record["outcome"] == "succeeded"
                && record["transport"] == "coordinator"
        });
        assert_eq!(answer.expect("an audited answer")["via"], via);
        s.turn("done?").await;
        let prompt = second_prompt(&s);
        assert!(prompt.contains("approved and made as the person: ok"), "{prompt}");
        s.on.daemon.close().await;
    });
}

#[test]
fn a_gate_answered_elsewhere_before_the_approval_is_not_answered_again_and_the_approval_says_so() {
    local(async {
        let _on = coordinator_on();
        let s = answering().await;
        s.turn("approve the rollout gate").await;
        let action = s.actions().await.remove(0);
        // The person answers the gate in Attention while the card waits.
        let hold = json!({ "runId": RUN, "requestId": "hi-ask", "optionId": "hold", "resume": false });
        s.call("inputs.answer", hold).await.unwrap();
        let decided = s.approve(&action.id).await;
        assert_includes(
            &decided,
            json!({ "status": "executed", "outcome": "failed", "code": "INPUT_CLOSED" }),
        );
        let answers = answered(&s).await;
        assert_eq!(answers.len(), 1);
        assert_includes(&answers[0], json!({ "answer": "hold" }));
        assert_eq!(answers[0]["actor"]["principalId"], json!("laptop"));
        assert_eq!(answers[0]["actor"].get("via"), None);
        s.turn("done?").await;
        let prompt = second_prompt(&s);
        assert!(prompt.contains("approved, but not applied"), "{prompt}");
        assert!(prompt.contains("nothing was answered"), "{prompt}");
        s.on.daemon.close().await;
    });
}
