//! Config options.

use std::rc::Rc;

use orrery_contracts::agents::AgentSession;
use orrery_js::json::to_value;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_session_fixture::*;

fn offered(session: &Rc<dyn AgentSession>) -> Vec<Value> {
    session.config_options().iter().map(to_value).collect()
}

/// The params of the last `turn/start`.
fn last_turn(peer: &Proc) -> Value {
    peer.all("turn/start").last().unwrap()["params"].clone()
}

#[test]
fn offers_codexs_visible_models_and_the_current_models_efforts_and_applies_a_change_to_the_next_turn() {
    local(async {
        let s = scripted(turns(completed));
        let session = open(&s, |_| {}).await.unwrap();
        assert_eq!(
            offered(&session),
            [
                json!({
                    "type": "select",
                    "id": "model",
                    "name": "Model",
                    "category": "model",
                    "currentValue": "gpt-5.5",
                    "options": [
                        { "value": "gpt-5.5", "name": "GPT-5.5", "description": "d" },
                        { "value": "gpt-5", "name": "GPT-5" },
                    ],
                }),
                json!({
                    "type": "select",
                    "id": "reasoning_effort",
                    "name": "Reasoning effort",
                    "category": "thought_level",
                    "currentValue": "low",
                    "options": [{ "value": "low", "name": "low" }, { "value": "high", "name": "high" }],
                }),
            ]
        );
        session
            .set_config_option("reasoning_effort", "high".into())
            .await
            .unwrap();
        for (option, value, why) in [
            ("model", "secret", "does not offer secret for model"),
            ("mode", "x", "has no option mode"),
        ] {
            let error = failure(session.set_config_option(option, value.into()).await);
            assert_contains(error.message(), why);
        }
        prompt(&session, "go").await.unwrap();
        assert_has(&last_turn(&s.peer()), json!({ "effort": "high" }));
        session.set_config_option("model", "gpt-5".into()).await.unwrap();
        let ids: Vec<Value> = offered(&session).iter().map(|o| o["id"].clone()).collect();
        assert_eq!(ids, ["model"]);
        session.close().await.unwrap();
    });
}

#[test]
fn offers_the_efforts_at_the_models_default_when_codexs_config_names_none() {
    local(async {
        let mut listed = models();
        listed["data"][0]["defaultReasoningEffort"] = json!("high");
        let s = scripted(
            turns(completed)
                .with("model/list", listed)
                .with("thread/start", thread(json!({ "reasoningEffort": null }))),
        );
        let session = open(&s, |_| {}).await.unwrap();
        let effort = || find(&offered(&session), json!({ "id": "reasoning_effort" }))["currentValue"].clone();
        assert_eq!(effort(), "high");
        // Shown, not chosen: Codex is still left to use its own default.
        prompt(&session, "go").await.unwrap();
        assert!(last_turn(&s.peer()).get("effort").is_none());
        session
            .set_config_option("reasoning_effort", "low".into())
            .await
            .unwrap();
        assert_eq!(effort(), "low");
        prompt(&session, "go").await.unwrap();
        assert_has(&last_turn(&s.peer()), json!({ "effort": "low" }));
        session.close().await.unwrap();
    });
}

#[test]
fn keeps_the_current_model_alone_when_codex_cannot_list_its_models() {
    local(async {
        let s = scripted(base().on("model/list", |request, peer| {
            peer.refuse(request, -32600, "unknown variant `model/list`");
            None
        }));
        let session = open(&s, |_| {}).await.unwrap();
        assert_eq!(
            offered(&session),
            [json!({
                "type": "select",
                "id": "model",
                "name": "Model",
                "category": "model",
                "currentValue": "gpt-5.5",
                "options": [{ "value": "gpt-5.5", "name": "gpt-5.5" }],
            })]
        );
        session.close().await.unwrap();
    });
}
