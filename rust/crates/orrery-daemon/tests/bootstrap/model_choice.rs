//! A model that a person saved for an agent is there after the daemon starts again. From
//! packages/cli/test/model-discovery-config-reload.test.ts.

use orrery_base::json;
use orrery_engine::session_model::selected_model;
use orrery_model::AgentSelector;
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::open;
use crate::program::Served;

const SAVED: &str = "\
agents:
  - id: model-test
    command: model-test-agent
    roles: [builder]
    models:
      - id: discovered-model
        name: Discovered model
    defaultModel: discovered-model
";

#[test]
fn loads_a_saved_model_choice_and_default_after_the_daemon_restarts() {
    let workspace = TempWorkspace::with_config("agents: []\n");
    let first = Served::start(&workspace, &[]);
    let before = first.call("config.get", json!({}));
    first.call(
        "config.set",
        json!({ "document": "config", "expectedRevision": before["config"]["revision"], "text": SAVED }),
    );
    let saved = first.call("config.get", json!({}));
    let applied = first.call(
        "config.apply",
        json!({
            "expectedRevision": saved["config"]["revision"],
            "expectedGeneration": before["generation"]["activeGeneration"],
        }),
    );
    assert_eq!(applied["outcome"], json!("restart-required"), "{applied}");
    assert_eq!(workspace.read("orrery.config.yaml"), SAVED);
    first.stopped();

    let reopened = Served::start(&workspace, &[]);
    let page = reopened.call(
        "operator.page",
        json!({ "target": reopened.hello()["identity"], "collection": "choices", "limit": 100 }),
    );
    let rows = page["items"].as_array().unwrap();
    let models: Vec<_> = rows.iter().filter(|row| row["kind"] == json!("model")).collect();
    assert_eq!(models.len(), 1, "{page}");
    assert_includes(
        models[0],
        json!({ "kind": "model", "agentId": "model-test", "modelId": "discovered-model" }),
    );
    reopened.stopped();

    // What a session of the agent is opened with.
    local(async {
        let opened = open(&workspace).await.unwrap();
        let named = AgentSelector::String("model-test".to_owned());
        let agent = opened.app.orchestrator.agents.resolve(&named).unwrap().agent;
        assert_eq!(selected_model(None, &agent).as_deref(), Some("discovered-model"));
        opened.close().await;
    });
}
