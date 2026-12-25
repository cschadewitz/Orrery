//! packages/integrations/test/jev-eval.live.test.ts: an opt-in live smoke, one real System One call
//! from a real run, with the credentials in the environment. Skipped unless both `TYPESAFE_API_KEY`
//! and `ORRERY_JEV_LIVE=1` are set, so the suite never touches the network by accident. See
//! docs/INTEGRATIONS.md, "Live smoke".

use orrery_base::json;
use orrery_testkit::{assert_includes, local};
use orrery_triggers::jev::JevEvalOptions;

use crate::support::*;

#[test]
fn records_an_evaluation_artifact_from_a_real_answer() {
    let set = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    if set("ORRERY_JEV_LIVE").as_deref() != Some("1") || set("TYPESAFE_API_KEY").is_none() {
        eprintln!("skipped: set ORRERY_JEV_LIVE=1 and TYPESAFE_API_KEY to ask the TypeSafe API");
        return;
    }
    local(async {
        let model = set("ORRERY_JEV_MODEL").unwrap_or_else(|| "jev-1.13.0".to_owned());
        let yaml = with(&routed(), "model: jev-1.13.0", &format!("model: {model}"));
        let h = JevTestHarness::new(&yaml, JevEvalOptions::default());
        let state = h
            .run(
                "routed",
                "1. An export button on the settings page. 2. It works in Safari.",
            )
            .await;
        // Whatever the model answered, the run must have finished through one of the workflow's own ends.
        assert_eq!(state.run.status.as_str(), "completed", "{:?}", state.run.error);
        let ended = ended_at(&state).unwrap();
        assert!(["agree", "disagree", "untested"].contains(&ended), "{ended}");

        let artifact = artifacts_of_kind(&state, "evaluation")[0];
        let data = h.front_matter(artifact).await.data;
        assert_includes(
            &data,
            json!({ "status": "ok", "model": { "requested": model, "resolved": model } }),
        );
        assert!(data["usage"]["inputTokens"].is_number());
        let answers = &data["answers"];
        assert_includes(
            answers,
            json!({ "conflict": { "type": "choice" }, "coverage": { "type": "score", "levels": 3 }, "tested": { "type": "noul" } }),
        );
        let choice = answers["conflict"]["choice"].as_str().unwrap();
        assert!(["none", "minor", "major"].contains(&choice), "{choice}");
        assert!(answers["tested"]["noul"].is_number());
        assert_includes(
            &step_for(&state, "jev").result.as_ref().unwrap().data,
            json!({ "status": "ok", "artifactId": artifact.id }),
        );
        println!("live JEV answers {answers:#}");
    });
}
