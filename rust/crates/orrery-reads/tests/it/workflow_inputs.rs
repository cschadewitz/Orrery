//! A preflight over a real orchestrator, from "guards a launch on exactly what the orchestrator admits, without
//! starting anything" in packages/daemon/test/workflow-inputs.test.ts.

use std::rc::Rc;

use orrery_base::ErrorCode;
use orrery_config::WorkflowInputsModel;
use orrery_config::workflow_inputs::WorkflowDefinitionResolver;
use orrery_core::workflow::workflow_revision;
use orrery_js::json;
use orrery_protocol::{WorkflowsValidateInputsParams, WorkflowsValidateInputsResult};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::workflow_model::{Daemon, yaml};

const TYPED: &str = r#"
id: typed
name: Typed
version: "3"
inputSchema: { fields: { count: { type: integer, required: true, minimum: 1 } } }
start: s
nodes: { s: { type: start }, e: { type: end } }
edges: [{ from: s, to: e }]
"#;

/// The model as the server makes it: it judges what the orchestrator would start a run on.
fn preflight(daemon: &Daemon) -> WorkflowInputsModel {
    let orchestrator = daemon.orchestrator.clone();
    let resolve: WorkflowDefinitionResolver = Rc::new(move |id, version| {
        let orchestrator = orchestrator.clone();
        Box::pin(async move { orchestrator.select_definition(&id, version.as_deref(), None).await })
    });
    WorkflowInputsModel::new(resolve)
}

fn asking(vars: serde_json::Value, version: Option<&str>) -> WorkflowsValidateInputsParams {
    WorkflowsValidateInputsParams {
        vars: json::from_value(vars).unwrap(),
        version: version.map(str::to_owned),
        ..WorkflowsValidateInputsParams::new("typed".to_owned())
    }
}

#[test]
fn a_preflight_answers_for_the_definition_a_run_would_start_on_and_leaves_nothing() {
    local(async {
        let typed = yaml(TYPED);
        let daemon = Daemon::with([typed.clone()]);
        let model = preflight(&daemon);
        let ask = |count: i64, version: Option<&str>| model.validate_inputs(asking(json!({ "count": count }), version));
        let bad = ask(0, None).await.unwrap();
        assert!(!bad.validation.ok);
        assert_eq!(bad.validation.errors[0].path, "vars.count");
        let good = ask(2, None).await.unwrap();
        assert!(good.validation.ok && good.validation.errors.is_empty() && good.validation.warnings.is_empty());
        assert_eq!((&*good.version, &good.revision), ("3", &workflow_revision(&typed)));
        // An unknown version is the orchestrator's error, not a result about another version.
        let gone = ask(2, Some("9")).await.unwrap_err();
        assert!(gone.is(ErrorCode::WorkflowVersionNotFound));

        let stores = daemon.orchestrator.stores();
        assert!(stores.events.list_runs().await.unwrap().is_empty());
        assert!(stores.workflows.versions("typed").await.unwrap().is_empty());

        // A file edited under a version that a run has recorded would not be admitted, and is not judged.
        let mut recorded = typed.clone();
        recorded.name = "Before the edit".to_owned();
        daemon.store(&recorded).await;
        assert!(ask(2, None).await.unwrap_err().is(ErrorCode::WorkflowInvalid));
    });
}

#[test]
fn a_launch_is_refused_with_the_issues_of_its_preflight_and_starts_when_there_were_none() {
    local(async {
        let typed = yaml(TYPED);
        let daemon = Daemon::with([typed.clone()]);
        let model = preflight(&daemon);
        let stores = daemon.orchestrator.stores();
        let launch = |vars: &serde_json::Value, judged: Option<&WorkflowsValidateInputsResult>| {
            let options = StartRunOptions {
                workflow_id: Some("typed".to_owned()),
                vars: json::from_value(vars.clone()).unwrap(),
                workflow_version: judged.map(|judged| judged.version.clone()),
                expected_workflow_revision: judged.map(|judged| judged.revision.clone()),
                ..StartRunOptions::default()
            };
            daemon.orchestrator.start_run(options, None)
        };
        for vars in [json!({ "count": 0 }), json!({}), json!({ "count": "2", "more": 1 })] {
            let judged = model.validate_inputs(asking(vars.clone(), None)).await.unwrap();
            assert!(!judged.validation.ok);
            // With what the preflight answered and without, the refusal is the same.
            for pinned in [None, Some(&judged)] {
                let refused = launch(&vars, pinned).await.unwrap_err();
                assert!(refused.is(ErrorCode::WorkflowInputInvalid), "{refused}");
                let told = json::to_value(&refused.details());
                assert_eq!(told["errors"], json::to_value(&judged.validation.errors));
                assert_eq!(told["warnings"], json::to_value(&judged.validation.warnings));
            }
        }
        assert!(stores.events.list_runs().await.unwrap().is_empty());
        assert!(stores.workflows.versions("typed").await.unwrap().is_empty());

        let vars = json!({ "count": 2 });
        let judged = model.validate_inputs(asking(vars.clone(), None)).await.unwrap();
        // One that was made for other content does not let this one through.
        let edited = WorkflowsValidateInputsResult {
            revision: "sha256:of-another".to_owned(),
            ..judged.clone()
        };
        assert!(launch(&vars, Some(&edited)).await.is_err());
        assert!(stores.events.list_runs().await.unwrap().is_empty());
        let run_id = launch(&vars, Some(&judged)).await.unwrap();
        let state = daemon.orchestrator.get_state(&run_id).await.unwrap();
        assert_eq!(state.run.workflow_version, "3");
        assert_eq!(stores.workflows.versions("typed").await.unwrap(), ["3"]);
    });
}
