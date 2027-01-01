//! What an approved start makes, and how it goes on.

use std::collections::BTreeMap;

use orrery_base::json;
use orrery_coordinator::one_off_start::OneOffStartInput;
use orrery_core::workflow::one_off_workflow_id;
use orrery_engine::turn_limit::TurnLimitState;
use orrery_js::json::to_value;
use orrery_model::{EffectReviewDecision, MutationActor, RunCoordinatorAttribution, RunStatus, RunTurnLimit};
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _, ReviewOptions};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::enabled;
use crate::world::{WORKSPACE_ID, World, about_an_area, configuration, line, prompt_log, quick, via};

/// Two branches, one of them a published workflow that runs another, then a gate, then an agent.
pub fn graph() -> orrery_base::Json {
    let branches = json!({ "a": { "graph": line(&[("work", work())]) }, "b": { "workflow": "child" } });
    about_an_area(line(&[
        ("both", json!({ "type": "parallel", "branches": branches })),
        (
            "ask",
            json!({ "type": "gate", "question": "Go on?", "options": ["yes", "no"] }),
        ),
        ("after", work()),
    ]))
}

fn work() -> orrery_base::Json {
    json!({
        "type": "agent",
        "agent": "worker",
        "prompt": "Tidy {{ vars.area }}",
        "produces": [{ "kind": "notes", "path": "notes.md" }],
    })
}

/// The configuration's own files, whole.
pub fn files(dir: &TempWorkspace) -> BTreeMap<String, String> {
    let entries = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap());
    let files = entries.filter_map(|entry| {
        let name = entry.file_name().into_string().unwrap();
        let own = !name.starts_with('.') && entry.file_type().unwrap().is_file();
        own.then(|| (name.clone(), dir.read(&name)))
    });
    files.collect()
}

pub fn listed(world: &World) -> Vec<String> {
    let generation = world.app.generations.current();
    generation
        .workflows
        .list()
        .map(|workflow| workflow.id.clone())
        .collect()
}

#[test]
fn runs_branches_a_published_workflow_and_agents_and_goes_on_from_its_gate_after_a_restart() {
    let _on = enabled();
    local(async {
        let dir = configuration();
        let first = World::new(&dir).await;
        let (_, approver) = first.owner().await;
        let snapshot = to_value(&*first.app.generations.current().snapshot);
        let before = (files(&dir), listed(&first));
        let input = first.approved(&approver, &graph());
        let run_id = first.started(&input).await;
        first.drives(1).await;
        let summary = first.app.orchestrator.get_summary(&run_id).await.unwrap();
        assert_eq!(summary.status, RunStatus::Paused);

        let id = one_off_workflow_id(&via().action, &input.graph_revision);
        let created = first.created(&run_id).await.unwrap();
        assert_eq!(created.workflow_id, id);
        assert_eq!(created.actor.unwrap().principal_id, "owner");
        let coordinator = created.coordinator.unwrap();
        assert_eq!(
            (&*coordinator.workspace_id, coordinator.thread_id, coordinator.action_id),
            (WORKSPACE_ID, via().coordinator, via().action)
        );
        assert_eq!(coordinator.attribution, RunCoordinatorAttribution::Verified);
        let one_off = created.one_off.unwrap();
        assert_eq!(
            (&*one_off.task, &one_off.graph_revision),
            ("Tidy up", &input.graph_revision)
        );
        assert_eq!(created.turn_limit, Some(input.turn_limit.clone()));
        assert_eq!(first.auth.ownership.owner(&run_id).unwrap().as_deref(), Some("owner"));

        let later = World::new(&dir).await;
        let engine = &later.app.orchestrator;
        let questions = engine.pending_inputs(Some(&run_id), None).await.unwrap();
        let answer = AnswerInput {
            request_id: questions[0].id.clone(),
            answer: "yes".to_owned(),
            run_id: Some(run_id.clone()),
            ..AnswerInput::default()
        };
        engine.answer(answer).await.unwrap();
        let ended = engine.resume(&run_id).await.unwrap().run;
        assert_eq!(ended.status, RunStatus::Completed);
        assert_eq!(ended.one_off.unwrap().task, "Tidy up");
        let prompts = std::fs::read_to_string(prompt_log(&dir)).unwrap();
        assert_eq!(prompts.matches("Tidy app").count(), 2);
        // Only the root is marked: its children are its own graphs and the published workflows.
        let summaries = engine.list_run_summaries().await.unwrap();
        let marked = summaries.iter().filter(|summary| summary.one_off.is_some());
        assert_eq!(marked.map(|summary| &summary.id).collect::<Vec<_>>(), [&run_id]);
        for workflow in [&*id, "child", "inner"] {
            assert!(
                summaries.iter().any(|summary| summary.workflow_id == workflow),
                "{workflow}"
            );
        }

        assert_eq!(files(&dir), before.0);
        assert_eq!(to_value(&*first.app.generations.current().snapshot), snapshot);
        for world in [&first, &later] {
            assert_eq!(listed(world), before.1);
            assert!(!world.app.generations.current().workflows.has(&id));
        }
    });
}

#[test]
fn asks_at_its_turn_limit_across_its_branches_and_a_restart_and_ends_when_it_is_told_to_stop() {
    let _on = enabled();
    local(async {
        let dir = configuration();
        let first = World::new(&dir).await;
        let (_, approver) = first.owner().await;
        // Two branches that each prompt their agent without end.
        let endless = json!({
            "start": "start",
            "nodes": { "start": { "type": "start" }, "work": work(), "end": { "type": "end" } },
            "edges": [
                { "from": "start", "to": "work" },
                { "from": "work", "to": "end", "when": "vars.area == 'never'" },
                { "from": "work", "to": "work" },
            ],
        });
        let branches = json!({ "a": { "graph": endless.clone() }, "b": { "graph": endless } });
        let graph = about_an_area(line(&[("both", json!({ "type": "parallel", "branches": branches }))]));
        let input = OneOffStartInput {
            turn_limit: RunTurnLimit { max: 3 },
            ..first.approved(&approver, &graph)
        };
        let run_id = first.started(&input).await;
        first.drives(1).await;
        let prompts = || {
            let log = std::fs::read_to_string(prompt_log(&dir)).unwrap();
            log.matches("Tidy app").count()
        };
        let summary = first.app.orchestrator.get_summary(&run_id).await.unwrap();
        assert_eq!(summary.status, RunStatus::Paused);
        assert_eq!(prompts(), 3);

        let later = World::new(&dir).await;
        let engine = &later.app.orchestrator;
        assert_eq!(
            engine.turn_limit_state(&run_id).await.unwrap(),
            Some(TurnLimitState {
                max: 3,
                allowed: 3,
                used: 3,
                stopped: false
            })
        );
        let questions = engine.pending_inputs(None, None).await.unwrap();
        assert_eq!(
            to_value(&questions[0])["context"]["turnLimit"],
            json!({ "used": 3, "allowed": 3, "more": 3 })
        );
        let answer = AnswerInput {
            request_id: questions[0].id.clone(),
            answer: "stop".to_owned(),
            ..AnswerInput::default()
        };
        engine.answer(answer).await.unwrap();
        let ended = engine.resume(&run_id).await.unwrap().run;
        assert_eq!(ended.status, RunStatus::Cancelled);
        assert_eq!(prompts(), 3);
    });
}

#[test]
fn answers_the_same_run_when_it_is_asked_again() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        let input = world.approved(&world.owner().await.1, &quick());
        let first = world.start(&input).await;
        assert_eq!(first["state"], json!("started"), "{first}");
        assert_eq!(world.start(&input).await, first);
        assert_eq!(world.roots().await.len(), 1);
    });
}

#[test]
fn a_checkpoint_attempt_of_a_failed_run_is_that_run_again() {
    let _on = enabled();
    local(async {
        let skip = json!({ "skip": true });
        let playbook = json!({ "kinds": { "notes": [skip, skip, skip, {}] } });
        let world = World::with(&configuration(), playbook).await;
        let (token, approver): (String, MutationActor) = world.owner().await;
        let graph = line(&[
            ("first", json!({ "type": "set", "vars": { "y": 1 } })),
            ("work", work()),
        ]);
        let input = world.approved(&approver, &about_an_area(graph));
        let run_id = world.started(&input).await;
        world.drives(1).await;
        let engine = &world.app.orchestrator;
        let failed = engine.get_state(&run_id).await.unwrap();
        assert_eq!(failed.run.status, RunStatus::Failed);
        let step = failed.steps.values().find(|step| step.node_id == "work").unwrap();
        let reviewed = engine.review_effect(
            &run_id,
            &step.id,
            EffectReviewDecision::RunAgain,
            ReviewOptions::default(),
        );
        reviewed.await.unwrap();

        let daemon = world.serve().await;
        let params = json!({ "runId": run_id, "idempotencyKey": "again" });
        let recovered = daemon.call(&token, "runs.recover", params).await.unwrap();
        assert_eq!(recovered["state"], json!("accepted"), "{recovered}");
        world.drives(2).await;
        let attempt = engine
            .get_state(recovered["runId"].as_str().unwrap())
            .await
            .unwrap()
            .run;
        assert_eq!(attempt.status, RunStatus::Completed);
        let expected = json!({ "oneOff": { "graphRevision": input.graph_revision }, "turnLimit": { "max": 9 } });
        assert_includes(&attempt, expected);
        daemon.close().await;
    });
}
