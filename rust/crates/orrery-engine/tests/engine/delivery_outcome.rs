//! The shipped SDLC must consume the deploy report's status, independently of interpreter
//! completion. From packages/engine/test/delivery-outcome.test.ts.

use std::rc::Rc;

use orrery_base::{Json, json, system_clock};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, AgentSpec, LocalHost, OpenSessionOptions, PromptInput, TurnResult,
};
use orrery_core::template::{load_templates, parse_deliverables_block};
use orrery_core::util::frontmatter::serialize_front_matter;
use orrery_core::workflow::load_workflows;
use orrery_model::config::parse_orrery_config;
use orrery_model::run::succeeded;
use orrery_model::{RunOutcome, RunStatus};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_testkit::{FakeSession, TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::agents::{Machine, Opening};
use crate::recovery::in_time;
use crate::support::Engine;

/// Long enough for the shipped rules on a deliverable's body.
const REPORT: &str = "A deterministic fixture report with enough useful text to meet the shipped minimum body \
                      length validation rule.";

/// Writes every deliverable its prompt asks for, and a deploy report with this status.
fn writer(options: OpenSessionOptions, delivery: &'static str) -> Rc<dyn AgentSession> {
    let host = options.host;
    let mut session = FakeSession::new("fake", &options.agent.id);
    session.cwd = options.cwd;
    session.on_prompt = Some(Box::new(move |input, _| {
        let host = host.clone();
        Box::pin(async move {
            for wanted in parse_deliverables_block(&text(&input))? {
                let data = if wanted.kind == "deploy-report" {
                    json!({ "status": delivery, "pullRequest": "", "ci": "not-configured" })
                } else {
                    json!({ "status": "done", "risk": "low", "branch": "test", "passed": true, "verdict": "approve" })
                };
                let report = serialize_front_matter(data.as_object().unwrap(), REPORT);
                host.fs().write_file(&wanted.path, &report).await?;
            }
            Ok(TurnResult::new(StopReason::EndTurn, 0))
        })
    }));
    Rc::new(session)
}

fn text(input: &PromptInput) -> String {
    match input {
        PromptInput::Text(text) => text.clone(),
        PromptInput::Blocks(blocks) => {
            let texts: Vec<_> = blocks.iter().map(|block| block.as_text().unwrap_or("")).collect();
            texts.join("\n")
        }
    }
}

/// An orchestrator with the shipped workflows and templates, over a directory of its own.
fn harness(dir: &TempWorkspace, delivery: &'static str) -> Engine {
    let repo_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
    let shipped = parse_orrery_config(&json!({})).unwrap();
    let agent = json!({
        "id": "scripted",
        "name": "Scripted test agent",
        "command": "unused",
        "roles": ["planner", "designer", "builder", "tester", "reviewer", "deployer", "decomposer"],
    });
    let agents = AgentRegistry::new(system_clock());
    let host = LocalHost::new("local".to_owned());
    agents.add_host(Rc::new(Machine(host.into()))).unwrap();
    agents.add_agent(AgentSpec::parse(&agent).unwrap()).unwrap();
    Engine::with([], |options| {
        options.agents = Rc::new(agents);
        options.workflows = Rc::new(load_workflows(&shipped.workflows, repo_root).unwrap());
        options.templates = Rc::new(load_templates(&shipped.templates, repo_root).unwrap());
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(dir.path().to_str().unwrap())));
        options.session_factory = Rc::new(Opening(move |options| writer(options, delivery)));
    })
}

fn reports_truthfully(delivery: &'static str) {
    local(async {
        let dir = TempWorkspace::new();
        let engine = harness(&dir, delivery);
        let item = json!({ "slug": "delivery", "title": "Delivery", "description": "Produce the requested change" });
        let state = in_time(engine.start_and_run("ai-sdlc", json!({ "workItem": item }))).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let done = delivery == "done";
        assert_eq!(succeeded(&state), done);
        let outcome = if done { RunOutcome::Success } else { RunOutcome::Failure };
        assert_eq!(state.run.outcome, Some(outcome));
        let last = &state.steps[state.step_order.last().unwrap()];
        assert_eq!(last.node_id, if done { "done" } else { "delivery-blocked" });
        let mut artifacts = state.artifacts.values();
        let report = artifacts.find(|artifact| artifact.name == "deployReport").unwrap();
        assert_eq!(report.data.get("status"), Some(&Json::from(delivery)));
    });
}

#[test]
fn reports_deploy_status_done_truthfully() {
    reports_truthfully("done");
}

#[test]
fn reports_deploy_status_blocked_truthfully() {
    reports_truthfully("blocked");
}

#[test]
fn reports_deploy_status_unknown_truthfully() {
    reports_truthfully("unknown");
}
