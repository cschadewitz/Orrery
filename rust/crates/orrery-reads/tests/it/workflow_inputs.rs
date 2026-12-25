//! A preflight over a real orchestrator, from "guards a launch on exactly what the orchestrator admits, without
//! starting anything" in packages/daemon/test/workflow-inputs.test.ts. Its launches wait for `start_run`.

use std::rc::Rc;

use orrery_base::ErrorCode;
use orrery_config::WorkflowInputsModel;
use orrery_config::workflow_inputs::WorkflowDefinitionResolver;
use orrery_core::workflow::workflow_revision;
use orrery_js::json;
use orrery_protocol::WorkflowsValidateInputsParams;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::local;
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

#[test]
fn a_preflight_answers_for_the_definition_a_run_would_start_on_and_leaves_nothing() {
    local(async {
        let typed = yaml(TYPED);
        let daemon = Daemon::with([typed.clone()]);
        let orchestrator = daemon.orchestrator.clone();
        let resolve: WorkflowDefinitionResolver = Rc::new(move |id, version| {
            let orchestrator = orchestrator.clone();
            Box::pin(async move { orchestrator.select_definition(&id, version.as_deref(), None).await })
        });
        let model = WorkflowInputsModel::new(resolve);
        let ask = |count: i64, version: Option<&str>| {
            model.validate_inputs(WorkflowsValidateInputsParams {
                vars: json::from_value(json!({ "count": count })).unwrap(),
                version: version.map(str::to_owned),
                ..WorkflowsValidateInputsParams::new("typed".to_owned())
            })
        };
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
