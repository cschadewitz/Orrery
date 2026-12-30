//! Runs of a workflow that Orrery wrote for one use (#2444, incubating flag `one-off-workflows`): it starts
//! only as what was approved, whoever names its id, and its run stays that run over a restart and a
//! recovery. What packages/cli/test/one-off-start-2444.test.ts asks of the orchestrator alone.

use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_core::features::only_features;
use orrery_core::workflow::{
    OneOffGraph, UnlistedWorkflowKind, one_off_definition, one_off_revision, one_off_workflow_id, unlisted_workflow_id,
};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::{
    DryRun, EffectReviewDecision, RunCoordinator, RunCoordinatorAttribution, RunOneOff, RunOrigin, RunStatus,
    RunTurnLimit, WorkflowDefinition, WorkflowGraph,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{
    AnswerInput, CheckpointAttemptOptions, InlineWorkflow, Orchestrator as _, OrchestratorControl as _, ReviewOptions,
    StartCheckpoint, StartRunOptions,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::{Stores, memory_stores};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::eval_trials::trial;
use crate::harness::Harness;
use crate::sdlc::sdlc;
use crate::support::{Engine, plain, starting, step, workflow};

const ACTION: &str = "act_1";
const BOTH: &[&str] = &["one-off-workflows", "coordinator"];
const NO_OTHER_WAY: &str = "was made by Orrery for one use and starts no other way";
const NOT_APPROVED: &str = "this is not the one-off workflow that was approved";

/// Runs the published workflow `child`, then asks.
const GRAPH: &str = r#"
id: any
name: Any
version: "1"
start: s
vars: { area: app }
nodes:
  s: { type: start }
  sub: { type: subworkflow, workflow: child }
  ask: { type: gate, question: "Go on?", options: ["yes", "no"] }
  e: { type: end }
edges:
  - { from: s, to: sub }
  - { from: sub, to: ask }
  - { from: ask, to: e }
"#;

fn graph() -> OneOffGraph {
    graph_of(&workflow(GRAPH))
}

fn graph_of(definition: &WorkflowDefinition) -> OneOffGraph {
    OneOffGraph {
        start: definition.start.clone(),
        nodes: definition.nodes.clone(),
        edges: definition.edges.clone(),
        vars: definition.vars.clone(),
        input_schema: definition.input_schema.clone(),
    }
}

fn coordinator(action: &str) -> RunCoordinator {
    RunCoordinator {
        workspace_id: "00000000-0000-4000-8000-000000000001".to_owned(),
        thread_id: "thr_01J00000000000000000000000".to_owned(),
        action_id: action.to_owned(),
        attribution: RunCoordinatorAttribution::Verified,
    }
}

/// The definition of an approved graph, and the launch of it.
fn approved(graph: &OneOffGraph) -> (WorkflowDefinition, StartRunOptions) {
    let revision = one_off_revision(graph);
    let definition = one_off_definition(graph, &one_off_workflow_id(ACTION, &revision), "Tidy up");
    let launch = StartRunOptions {
        workflow_version: Some("1".to_owned()),
        one_off: Some(RunOneOff {
            task: "Tidy up".to_owned(),
            graph_revision: revision,
        }),
        turn_limit: Some(RunTurnLimit { max: 9 }),
        coordinator: Some(coordinator(ACTION)),
        ..starting(&definition.id, json!({}))
    };
    (definition, launch)
}

fn engine(stores: Stores) -> Engine {
    Engine::with([plain("child", "1")], |options| {
        options.stores = stores;
        options.human_input = Some(Rc::new(PausingHumanInput));
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
    })
}

async fn refused(engine: &Engine, options: StartRunOptions) -> OrreryError {
    let checked = engine.orchestrator.validate_start_run(&options, None).await;
    let started = engine.orchestrator.start_run(options, None).await.unwrap_err();
    let checked = checked.err().expect("a check that refuses what a start refuses");
    assert_eq!((checked.code(), checked.message()), (started.code(), started.message()));
    started
}

#[test]
fn marks_the_root_alone_and_goes_on_from_its_gate_in_another_process_with_the_flags_off() {
    local(async {
        let stores = memory_stores(None);
        let on = only_features(BOTH);
        let (definition, launch) = approved(&graph());
        stores.workflows.put(&definition).await.unwrap();
        let first = engine(stores.clone()).orchestrator;
        let run_id = first.start_run(launch.clone(), None).await.unwrap();
        assert_eq!(first.run(&run_id).await.unwrap().run.status, RunStatus::Paused);
        let events = stores.events.read(&run_id).await.unwrap();
        let created = &to_value(&events[0])["payload"];
        assert_eq!(created["workflowId"], json!(definition.id));
        assert_eq!(created["oneOff"], to_value(&launch.one_off));
        assert_eq!(created["turnLimit"], json!({ "max": 9 }));
        drop(on);

        let _off = only_features(&[]);
        let later = engine(stores).orchestrator;
        let [ask] = later
            .pending_inputs(Some(&run_id), None)
            .await
            .unwrap()
            .try_into()
            .unwrap();
        let answer = AnswerInput {
            request_id: ask.id,
            answer: "yes".to_owned(),
            ..AnswerInput::default()
        };
        later.answer(answer).await.unwrap();
        let ended = later.resume(&run_id).await.unwrap().run;
        assert_eq!((ended.status, ended.one_off), (RunStatus::Completed, launch.one_off));
        let runs = later.list_run_summaries().await.unwrap();
        assert_eq!(runs.len(), 2);
        let marked = runs
            .iter()
            .filter(|run| run.one_off.is_some() || run.turn_limit.is_some());
        assert_eq!(marked.map(|run| &run.id).collect::<Vec<_>>(), [&run_id]);
    });
}

#[test]
fn starts_no_other_way() {
    local(async {
        let _on = only_features(&["one-off-workflows", "coordinator", "evals"]);
        let engine = engine(memory_stores(None));
        let (definition, launch) = approved(&graph());
        let stores = engine.orchestrator.stores();
        stores.workflows.put(&definition).await.unwrap();
        let parent = engine.open("child").await;

        // Nobody who names its id and version, as whatever.
        let plainly = StartRunOptions {
            one_off: None,
            coordinator: None,
            turn_limit: None,
            ..launch.clone()
        };
        let as_a_child = StartRunOptions {
            parent_run_id: Some(parent.clone()),
            ..plainly.clone()
        };
        let as_a_trial = StartRunOptions {
            eval_trial: Some(trial()),
            ..plainly.clone()
        };
        let by_the_coordinator = StartRunOptions {
            coordinator: launch.coordinator.clone(),
            ..plainly.clone()
        };
        for options in [plainly, as_a_child, as_a_trial, by_the_coordinator] {
            let error = refused(&engine, options).await;
            assert_eq!(*error.code(), ErrorCode::NotSupported);
            assert_eq!(error.message(), format!("workflow '{}' {NO_OTHER_WAY}", definition.id));
        }

        // The mark passes only with the action whose id the workflow has, and for the graph it names.
        let of_another_action = StartRunOptions {
            coordinator: Some(coordinator("act_2")),
            ..launch.clone()
        };
        let of_no_action = StartRunOptions {
            coordinator: None,
            ..launch.clone()
        };
        let mark = |task: &str, graph_revision: &str| StartRunOptions {
            one_off: Some(RunOneOff {
                task: task.to_owned(),
                graph_revision: graph_revision.to_owned(),
            }),
            ..launch.clone()
        };
        let revision = &launch.one_off.as_ref().unwrap().graph_revision;
        let of_another_graph = mark("Tidy up", &format!("sha256:{}", "0".repeat(64)));
        let malformed = mark("", revision);
        for options in [of_another_action, of_no_action, of_another_graph, malformed] {
            let error = refused(&engine, options).await;
            assert_eq!((error.code(), error.message()), (&ErrorCode::RunState, NOT_APPROVED));
        }

        // Nor is such a run also something else.
        let origin = json!({
            "workspaceId": "00000000-0000-4000-8000-000000000009",
            "runId": "run_00000000-0000-4000-8000-000000000009",
        });
        let origin: RunOrigin = from_value(origin).unwrap();
        let inline = InlineWorkflow {
            graph: Rc::new(from_value(to_value(&graph())).unwrap()),
            id: definition.id.clone(),
            version: None,
            capabilities: None,
        };
        let also = |change: &dyn Fn(&mut StartRunOptions)| {
            let mut options = launch.clone();
            // It would be looked at first (#2443).
            options.turn_limit = None;
            change(&mut options);
            options
        };
        for options in [
            also(&|options| options.eval_trial = Some(trial())),
            also(&|options| options.parent_run_id = Some(parent.clone())),
            also(&|options| options.origin = Some(origin.clone())),
            also(&|options| options.inline = Some(inline.clone())),
        ] {
            let error = refused(&engine, options).await;
            let message = "a one-off workflow runs only as a run of its own";
            assert_eq!((error.code(), error.message()), (&ErrorCode::NotSupported, message));
        }
        assert_eq!(stores.events.list_runs().await.unwrap(), [parent]);
        engine.orchestrator.start_run(launch, None).await.unwrap();
    });
}

#[test]
fn needs_both_flags_to_start() {
    local(async {
        let engine = engine(memory_stores(None));
        let (definition, launch) = approved(&graph());
        engine.orchestrator.stores().workflows.put(&definition).await.unwrap();
        for flags in [&[][..], &["one-off-workflows"], &["coordinator"]] {
            let _some = only_features(flags);
            let unlimited = StartRunOptions {
                turn_limit: None,
                ..launch.clone()
            };
            let error = refused(&engine, unlimited).await;
            assert_eq!(
                (error.code(), error.message()),
                (
                    &ErrorCode::NotSupported,
                    "one-off workflows need the incubating 'one-off-workflows' flag: set \
                     ORRERY_INCUBATING=one-off-workflows and the experimental 'coordinator' flag: set \
                     experimental: { coordinator: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=coordinator"
                )
            );
        }
    });
}

#[test]
fn does_not_stop_a_persons_workflow_whose_id_looks_like_one_and_tells_it_from_another_under_that_id() {
    local(async {
        let lookalike = format!("orrery-one-off-{}", "0".repeat(32));
        let prompt_test = unlisted_workflow_id(UnlistedWorkflowKind::EvalPrompt, "mine");
        let engine = Engine::new([plain(&lookalike, "1"), plain(&prompt_test, "1")]);
        let workflows = &engine.orchestrator.stores().workflows;
        for id in [&lookalike, &prompt_test] {
            let mut other = plain(id, "2");
            other.vars.insert("other".to_owned(), json!(1));
            workflows.put(&other).await.unwrap();
            let stored = |version: Option<&str>| StartRunOptions {
                workflow_version: version.map(str::to_owned),
                ..starting(id, json!({}))
            };
            let error = refused(&engine, stored(Some("2"))).await;
            assert_eq!(error.message(), format!("workflow '{id}' {NO_OTHER_WAY}"));
            for version in [None, Some("1")] {
                let run = engine.orchestrator.start_run(stored(version), None).await.unwrap();
                let ended = engine.orchestrator.run(&run).await.unwrap().run;
                assert_eq!((ended.status, ended.one_off), (RunStatus::Completed, None));
            }
        }
    });
}

/// From evals-prompt-2472.test.ts: the workflow made for a prompt runs as a trial and in no other way, also while a
/// person's workflow has its id, and a trial opens the way to no other kind.
#[test]
fn a_prompts_workflow_starts_only_as_a_trial() {
    local(async {
        let _on = only_features(&["evals"]);
        let prompt_test = unlisted_workflow_id(UnlistedWorkflowKind::EvalPrompt, "mine");
        let one_off = one_off_workflow_id(ACTION, "sha256:00");
        for registered in [vec![], vec![plain(&prompt_test, "a person's")]] {
            let engine = Engine::new(registered);
            let stored = |id: &str, eval_trial| StartRunOptions {
                workflow_version: Some("1".to_owned()),
                eval_trial,
                ..starting(id, json!({}))
            };
            for id in [&prompt_test, &one_off] {
                let workflows = &engine.orchestrator.stores().workflows;
                workflows.put(&plain(id, "1")).await.unwrap();
                let error = refused(&engine, stored(id, None)).await;
                assert_eq!(error.message(), format!("workflow '{id}' {NO_OTHER_WAY}"));
            }
            let error = refused(&engine, stored(&one_off, Some(trial()))).await;
            assert_eq!(error.message(), format!("workflow '{one_off}' {NO_OTHER_WAY}"));
            let launch = stored(&prompt_test, Some(trial()));
            let run = engine.orchestrator.start_run(launch, None).await.unwrap();
            let ended = engine.orchestrator.run(&run).await.unwrap().run;
            assert_eq!((ended.status, ended.eval_trial), (RunStatus::Completed, Some(trial())));
            assert_eq!(
                (ended.workflow_id, ended.workflow_version),
                (prompt_test.clone(), "1".to_owned())
            );
        }
    });
}

#[test]
fn a_workflow_that_is_not_recorded_can_only_be_checked() {
    local(async {
        let _on = only_features(BOTH);
        let engine = engine(memory_stores(None));
        let (definition, launch) = approved(&graph());
        let id = definition.id.clone();
        let options = StartRunOptions {
            unrecorded: Some(Arc::new(definition)),
            ..launch
        };
        let checked = engine.orchestrator.validate_start_run(&options, None).await.unwrap();
        assert_eq!(checked.definition.id, id);
        // Whatever it is for: the id's own kind decides only of what is recorded.
        let plainly = StartRunOptions {
            one_off: None,
            ..options.clone()
        };
        engine.orchestrator.validate_start_run(&plainly, None).await.unwrap();
        let error = engine.orchestrator.start_run(options, None).await.unwrap_err();
        let message = "a workflow that is not recorded can only be checked";
        assert_eq!((error.code(), error.message()), (&ErrorCode::RunState, message));
        let stores = engine.orchestrator.stores();
        assert!(stores.events.list_runs().await.unwrap().is_empty());
        assert!(stores.workflows.versions(&id).await.unwrap().is_empty());
    });
}

#[test]
fn a_checkpoint_attempt_of_a_failed_one_is_that_run_again_whatever_the_flags_say_by_then() {
    local(async {
        let on = only_features(BOTH);
        let h = Harness::new(json!({ "kinds": {
            "spec": [{
                "data": { "status": "ready", "risk": "low" },
                "body": "# Spec\n\nEnough words to satisfy the minimum body length requirement of the design step.",
            }],
            "implementation": [{ "skip": true }],
        } }));
        let o = &h.orchestrator;
        let given = sdlc();
        let published = o.validate_start_run(&given, None).await.unwrap().definition;
        let (definition, launch) = approved(&graph_of(&published));
        o.stores().workflows.put(&definition).await.unwrap();
        let launch = StartRunOptions {
            vars: given.vars,
            ..launch
        };
        let failed = h.start_and_run(launch.clone()).await;
        assert_eq!(failed.run.status, RunStatus::Failed);
        let (build, again) = (step(&failed, "build"), EffectReviewDecision::RunAgain);
        let reviewed = o.review_effect(&failed.run.id, &build.id, again, ReviewOptions::default());
        reviewed.await.unwrap();
        drop(on);

        let _off = only_features(&[]);
        let attempt = CheckpointAttemptOptions {
            run_id: failed.run.id.clone(),
            ..CheckpointAttemptOptions::default()
        };
        let attempt = o.start_checkpoint_attempt(attempt).await.unwrap();
        let summary = o.get_summary(&attempt).await.unwrap();
        assert_eq!(
            (summary.one_off, summary.turn_limit),
            (launch.one_off, launch.turn_limit)
        );
    });
}

/// Launches made up at random around a one-off workflow: rust/vectors/engine/one-off.rec.mjs. `MADE_UP_STARTS` plays
/// others than those that are kept, recorded under another name.
#[test]
fn admits_and_refuses_made_up_launches_as_the_typescript_engine_does() {
    let recorded = std::env::var("MADE_UP_STARTS").unwrap_or("engine/one-off.starts".to_owned());
    for case in orrery_vectors::load(&recorded).cases() {
        let orrery_vectors::Answer::Output(expected) = &case.answer else {
            panic!("case {} was not played", case.name)
        };
        let answer = local(play(parse(&case.input).unwrap()));
        assert_eq!(answer, parse(expected).unwrap(), "case {}: {}", case.name, case.input);
    }
}

/// `[id, version, graph]`.
fn parsed(named: &Json) -> WorkflowDefinition {
    let mut whole = named[2].as_object().unwrap().clone();
    whole.insert("id".to_owned(), named[0].clone());
    whole.insert("name".to_owned(), named[0].clone());
    whole.insert("version".to_owned(), named[1].clone());
    workflow(&stringify(&Json::Object(whole)))
}

/// The options of a launch as its JSON writes them.
fn launch_of(launch: &Json, unrecorded: &Json, parent: &str) -> StartRunOptions {
    fn read<T: serde::de::DeserializeOwned>(launch: &Json, name: &str) -> Option<T> {
        launch.get(name).map(|value| from_value(value.clone()).unwrap())
    }
    let inline = launch.get("inline").map(|inline| {
        let graph = WorkflowGraph::parse(&inline["graph"]).unwrap();
        InlineWorkflow {
            graph: Rc::new(graph),
            id: inline["id"].as_str().unwrap().to_owned(),
            version: None,
            capabilities: None,
        }
    });
    let checkpoint = launch.get("checkpoint").map(|checkpoint| StartCheckpoint {
        run_id: checkpoint["runId"].as_str().unwrap().to_owned(),
        seed: from_value(checkpoint["seed"].clone()).unwrap(),
        inputs: checkpoint
            .get("inputs")
            .map(|inputs| from_value(inputs.clone()).unwrap()),
    });
    let parent_run_id = read::<String>(launch, "parentRunId");
    StartRunOptions {
        workflow_id: read(launch, "workflowId"),
        workflow_version: read(launch, "workflowVersion"),
        expected_workflow_revision: read(launch, "expectedWorkflowRevision"),
        vars: read(launch, "vars"),
        one_off: read(launch, "oneOff"),
        coordinator: read(launch, "coordinator"),
        turn_limit: read(launch, "turnLimit"),
        parent_run_id: parent_run_id.map(|id| id.replace("$PARENT", parent)),
        request_id: read(launch, "requestId"),
        work_item_id: read(launch, "workItemId"),
        origin: read(launch, "origin"),
        eval_trial: read(launch, "evalTrial"),
        inline,
        checkpoint,
        unrecorded: (!unrecorded.is_null()).then(|| Arc::new(parsed(unrecorded))),
        ..StartRunOptions::default()
    }
}

async fn play(input: Json) -> Json {
    let list = |name: &str| input[name].as_array().unwrap().clone();
    let stores = memory_stores(None);
    for definition in list("stored") {
        stores.workflows.put(&parsed(&definition)).await.unwrap();
    }
    let at = "2026-03-01T09:00:00.000Z";
    let request = json!({
        "id": "req_1", "title": "A request", "body": "", "source": { "kind": "manual" },
        "status": "new", "labels": [], "createdAt": at, "updatedAt": at,
    });
    stores.requests.put(from_value(request).unwrap()).await.unwrap();
    let registered = list("registered");
    let engine = |dry_run: Option<DryRun>| {
        Engine::with(registered.iter().map(parsed), |options| {
            options.stores = stores.clone();
            options.human_input = Some(Rc::new(PausingHumanInput));
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/work")));
            options.dry_run = dry_run;
        })
    };
    let above = StartRunOptions {
        turn_limit: input["parentLimit"].as_i64().map(|max| RunTurnLimit { max }),
        ..starting("child", json!({}))
    };
    let on = only_features(BOTH);
    let parent = engine(None).orchestrator.start_run(above, None).await.unwrap();
    drop(on);
    let mark = json!({ "definitionRevision": "sha256:00", "fixtures": "sha256:01", "capabilities": "sha256:02" });
    let dry_run = (input["dryRun"] == json!(true)).then(|| from_value(mark).unwrap());
    let orchestrator = engine(dry_run).orchestrator;
    let options = launch_of(&input["launch"], &input["unrecorded"], &parent);
    let nameless = |value: &Json| parse(&stringify(value).replace(&parent, "$PARENT")).unwrap();
    let told = |error: OrreryError| nameless(&json!({ "code": error.code().as_str(), "message": error.message() }));

    let flags = list("flags");
    let flags: Vec<&str> = flags.iter().map(|flag| flag.as_str().unwrap()).collect();
    let _only = only_features(&flags);
    let checked = match orchestrator.validate_start_run(&options, None).await {
        Ok(start) => json!({ "id": start.definition.id, "version": start.definition.version, "vars": start.vars }),
        Err(error) => told(error),
    };
    let mut limit = Json::Null;
    let started = match orchestrator.start_run(options, None).await {
        Ok(run_id) => {
            let inputs = stores.execution.get_inputs(&run_id).await.unwrap();
            if let Some(recorded) = inputs.and_then(|inputs| inputs.turn_limit) {
                let recorded = stringify(&nameless(&to_value(&recorded)));
                limit = parse(&recorded.replace(&run_id, "$RUN")).unwrap();
            }
            nameless(&to_value(&stores.events.read(&run_id).await.unwrap()[0])["payload"])
        }
        Err(error) => told(error),
    };
    let id = input["launch"]["workflowId"].as_str().unwrap();
    json!({
        "checked": checked,
        "started": started,
        "limit": limit,
        "runs": stores.events.list_runs().await.unwrap().len(),
        "versions": stores.workflows.versions(id).await.unwrap(),
    })
}
