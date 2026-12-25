//! `signal_extractor`: a plugin's signals, those that cannot be read, and an extractor that fails.

use indexmap::IndexMap;
use orrery_base::{LogLevel, json, silent_logger};
use orrery_core::plan::{PlanSignals, SignalArtifact};
use orrery_hooks::plugin_host::signal_extractor;
use orrery_testkit::{Lines, local};
use pretty_assertions::assert_eq;

use crate::support::plugins;

/// What extractor 2, the text of a JavaScript function of the artifact, finds.
async fn extracted(extract: &str) -> Option<PlanSignals> {
    let methods = format!(
        "{{ 'signals.extract': ({{ extractor, artifact }}) => {{ if (extractor === 2) return ({extract})(artifact); }} }}"
    );
    let extractor = signal_extractor(&plugins(&methods).await, 2, silent_logger());
    let data = IndexMap::from([("level".to_owned(), json!("high"))]);
    extractor(SignalArtifact {
        kind: "review",
        name: "security",
        data: &data,
    })
}

#[test]
fn a_plugins_signals_are_read_with_the_schemas_defaults() {
    local(async {
        let found = extracted(
            "({ kind, name, data }) => ({
                risks: [{ key: 'leak', title: `${kind} ${name} ${data.level}` }],
                decisions: [{ key: 'db', title: 'Which?', options: [{ key: 'a', name: 'A' }] }],
                dependencies: ['decision:db'],
                issues: ['one more'],
            })",
        )
        .await
        .unwrap();
        assert_eq!(
            (&*found.risks[0].key, &*found.risks[0].title),
            ("leak", "review security high")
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
fn an_extractor_that_throws_is_an_issue_of_the_artifact_and_is_logged() {
    local(async {
        let lines = Lines::new();
        let host = plugins("{ 'signals.extract': () => { throw new Error('no table') } }").await;
        let extractor = signal_extractor(&host, 0, lines.clone());
        let data = IndexMap::new();
        let artifact = SignalArtifact {
            kind: "review",
            name: "security",
            data: &data,
        };
        let found = extractor(artifact).unwrap();
        assert_eq!(found.issues, ["a plugin's signal extractor failed: no table"]);
        assert!(found.risks.is_empty());
        assert_eq!(lines.at(LogLevel::Error), ["a plugin's signal extractor failed"]);
        assert_eq!(lines.all()[0].fields["error"], "no table");
    });
}
