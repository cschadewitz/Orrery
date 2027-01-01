//! `signal_extractor`: a plugin's signals, those that cannot be read, and an extractor that fails.

use orrery_base::{Result, json};
use orrery_core::plan::PlanSignals;
use orrery_hooks::plugin_host::signal_extractor;
use orrery_js::json::from_value;
use orrery_model::Artifact;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::plugins;

fn artifact() -> Artifact {
    let artifact = json!({
        "id": "artifact-1", "kind": "review", "name": "security", "mediaType": "text/markdown",
        "contentHash": "0", "size": 1, "version": 1, "parents": [], "data": { "level": "high" },
        "producedBy": { "runId": "run-1", "stepRunId": "step-1", "nodeId": "n", "attempt": 1 },
        "createdAt": "2026-01-01T00:00:00.000Z",
    });
    from_value(artifact).unwrap()
}

/// What extractor 2, the text of a JavaScript function of the artifact, finds.
async fn asked(extract: &str) -> Result<Option<PlanSignals>> {
    let methods = format!(
        "{{ 'signals.extract': ({{ extractor, artifact }}) => {{ if (extractor === 2) return ({extract})(artifact); }} }}"
    );
    let extractor = signal_extractor(&plugins(&methods).await, 2);
    extractor(&artifact()).await
}

async fn extracted(extract: &str) -> Option<PlanSignals> {
    asked(extract).await.unwrap()
}

#[test]
fn a_plugins_signals_are_read_with_the_schemas_defaults() {
    local(async {
        let found = extracted(
            "({ id, kind, name, data }) => ({
                risks: [{ key: 'leak', title: `${id} ${kind} ${name} ${data.level}` }],
                decisions: [{ key: 'db', title: 'Which?', options: [{ key: 'a', name: 'A' }] }],
                dependencies: ['decision:db'],
                issues: ['one more'],
            })",
        )
        .await
        .unwrap();
        assert_eq!(
            (&*found.risks[0].key, &*found.risks[0].title),
            ("leak", "artifact-1 review security high")
        );
        assert_eq!(found.risks[0].description, "");
        assert_eq!(
            (&*found.decisions[0].options[0].name, found.decisions[0].scale),
            ("A", 10)
        );
        assert_eq!(found.dependencies.len(), 1);
        assert_eq!(found.issues, ["one more"]);
    });
}

#[test]
fn an_extractor_that_finds_nothing_gives_nothing() {
    local(async {
        assert!(extracted("() => undefined").await.is_none());
        assert!(extracted("() => null").await.is_none());
    });
}

#[test]
fn what_cannot_be_read_becomes_an_issue_and_the_rest_is_kept() {
    local(async {
        let found = extracted(
            "() => ({ risks: [{ key: 'a', title: 'A' }, { key: 'b' }], decisions: 'none', issues: [{ a: 1 }] })",
        );
        let found = found.await.unwrap();
        assert_eq!(found.risks.len(), 1);
        assert!(found.issues[0].starts_with("risks[1]: title: "), "{:?}", found.issues);
        assert_eq!(found.issues[1..], ["decisions: not a list", r#"{"a":1}"#]);
        assert_eq!(
            extracted("() => ({ issues: 'one' })").await.unwrap().issues,
            ["issues: not a list"]
        );
    });
}

#[test]
fn an_extractor_that_throws_is_an_error() {
    local(async {
        let error = asked("() => { throw new Error('no table') }").await.unwrap_err();
        assert_eq!((error.is_orrery(), error.message()), (false, "no table"));
    });
}
