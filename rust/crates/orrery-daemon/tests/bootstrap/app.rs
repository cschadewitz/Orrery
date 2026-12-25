//! The engine that `bootstrap` wires. From packages/cli/test/bootstrap.test.ts, its cases about
//! `bootstrap`, `makeHumanInput` and `makeSessionFactory`.

use std::rc::Rc;

use orrery_acp::open_acp_session;
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_base::{ErrorCode, json};
use orrery_contracts::agents::OpenSessionOptions;
use orrery_hosts::local_host::LocalHost;
use orrery_model::{AgentSpec, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_schema::Parse as _;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::{open, refused, text, tiny};

#[test]
fn wires_an_app_from_a_config_file_on_disk() {
    local(async {
        let workspace = tiny();
        let opened = open(&workspace).await.unwrap();
        assert_eq!(opened.app.config_dir, text(workspace.path()));
        assert!(opened.app.orchestrator.workflows.has("tiny"));
        assert_eq!(opened.app.plan.list_plans().await.unwrap(), []);
        opened.close().await;
    });
}

#[test]
fn refuses_to_start_when_a_workflow_does_not_validate_listing_every_problem() {
    local(async {
        let workspace = TempWorkspace::with_config("version: 1\nworkflows: [broken.yaml]\ntemplates: []\n");
        workspace.write(
            "broken.yaml",
            "id: broken\nname: Broken\nstart: s\nnodes:\n  s: { type: start }\n  gone: { type: subworkflow, \
             workflow: missing }\nedges:\n  - { from: s, to: gone }\n",
        );
        let error = refused(&workspace).await;
        assert!(error.is(ErrorCode::WorkflowInvalid), "{error:?}");
        let problems = [
            "broken: workflow(broken).nodes: graph must contain at least one end node (or a custom node that ends \
             the run)",
            "broken: workflow(broken).nodes.gone: node 'gone' has no outgoing edges",
            "broken: workflow(broken).nodes.gone.workflow: referenced workflow 'missing' is not registered",
        ];
        assert_eq!(error.detail("problems"), Some(&json!(problems)));
        assert_eq!(
            error.message(),
            format!("workflow validation failed:\n  - {}", problems.join("\n  - "))
        );
    });
}

/// `serve` gives the engine `PausingHumanInput`, whatever `humanInput.mode` says: a daemon that answered for
/// a person, or prompted where nobody looks, would be worse than one that waits. `auto` and `cli` are for the
/// commands that run a workflow themselves.
#[test]
fn parks_every_gate_whatever_mode_the_config_names() {
    for mode in ["{ mode: auto, option: go }", "{ mode: cli }", "{ mode: pause }"] {
        local(async {
            let workspace = TempWorkspace::with_config(&format!(
                "version: 1\nworkflows: [gated.yaml]\ntemplates: []\nhumanInput: {mode}\n"
            ));
            workspace.write(
                "gated.yaml",
                "id: gated\nname: Gated\nstart: s\nnodes:\n  s: { type: start }\n  g: { type: gate, question: Go?, \
                 options: [go] }\n  done: { type: end }\nedges:\n  - { from: s, to: g }\n  - { from: g, to: done }\n",
            );
            let opened = open(&workspace).await.unwrap();
            let selection = LaunchSelection::workflow("gated");
            let launch = opened.app.generations.capture_launch(selection).await.unwrap();
            let run_id = launch.start_run(StartRunOptions::default()).await.unwrap();
            let state = opened.app.orchestrator.run(&run_id).await.unwrap();
            assert_eq!(state.run.status, RunStatus::Paused, "{mode}");
            opened.close().await;
        });
    }
}

/// #1176, and that the app has the factory that binds Orrery's own files to a session (#271), not the ACP
/// client alone: the two refuse a read-only session in words of their own.
#[test]
fn an_app_opens_sessions_with_its_own_factory_and_never_a_read_only_one_over_acp() {
    local(async {
        let workspace = TempWorkspace::with_config(
            "version: 1\nworkflows: []\ntemplates: []\nagents:\n  - { id: a, command: no-such-agent }\n",
        );
        let opened = open(&workspace).await.unwrap();
        let read_only = || {
            let host = Rc::new(LocalHost::new(orrery_model::LocalHost::new("local".to_owned())));
            let agent = AgentSpec::parse(&json!({ "id": "a", "command": "no-such-agent" })).unwrap();
            OpenSessionOptions {
                read_only: true,
                ..OpenSessionOptions::new(host, agent, text(workspace.path()))
            }
        };
        let factory = opened.app.orchestrator.session_factory.get();
        let refused = factory.open(read_only(), None).await.err().expect("a refusal");
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        assert!(refused.message().contains("cannot run a code review step"), "{refused}");
        let refused = open_acp_session(read_only()).await.err().expect("a refusal");
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        assert!(refused.message().contains("cannot be opened read-only"), "{refused}");
        opened.close().await;
    });
}
