//! `hooks-trust-hash-1933.test.ts` (#1933): canonical hook JSON, and the trust hash over a definition and
//! its program's digest. TypeScript also refuses a value that JSON cannot hold; there is none here.

use orrery_base::{Json, json};
use orrery_core::hooks::*;
use orrery_js::json::{parse, stringify, to_value};

use crate::support::*;

fn no_prod_psql() -> Json {
    json!({
        "id": "no-prod-psql",
        "event": "tool.pre",
        "match": { "kind": "execute", "tool": "*psql*" },
        "command": { "program": "/opt/hooks/deny-prod.mjs", "interpreter": "node", "args": ["--strict"] },
        "timeout": 5,
        "env": { "MODE": "enforce", "TOKEN": { "secret": "pager-token" } },
    })
}

fn program() -> String {
    hook_digest("#!/usr/bin/env node\nprocess.exit(2)\n")
}

/// What is trusted: the hook above, unless a test changes a part.
struct Subject {
    origin: HookOrigin,
    definition: HookDefinition,
    program_digest: Option<String>,
    interpreter_path: Option<&'static str>,
}

impl Subject {
    fn new() -> Self {
        Self::of(&no_prod_psql())
    }

    fn of(hook: &Json) -> Self {
        Subject {
            origin: HookOrigin::Daemon,
            definition: definition(hook),
            program_digest: Some(program()),
            interpreter_path: Some("/usr/bin/node"),
        }
    }

    fn borrowed(&self) -> HookTrustSubject<'_> {
        HookTrustSubject {
            origin: &self.origin,
            definition: &self.definition,
            program_digest: self.program_digest.as_deref(),
            interpreter_path: self.interpreter_path,
            server_definition: None,
        }
    }

    fn hash(&self) -> String {
        hook_trust_hash(self.borrowed()).unwrap()
    }

    fn refusal(&self) -> String {
        hook_trust_hash(self.borrowed()).unwrap_err().message().to_owned()
    }
}

/// `value` with every object's keys in reverse order.
fn reversed(value: &Json) -> Json {
    match value {
        Json::Array(items) => items.iter().map(reversed).collect(),
        Json::Object(object) => Json::Object(
            object
                .iter()
                .rev()
                .map(|(key, item)| (key.clone(), reversed(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[test]
fn canonical_json_sorts_keys_keeps_an_arrays_order_and_has_no_whitespace() {
    let value = json!({ "b": [3, { "y": 1, "x": "é" }], "a": null, "d": true });
    assert_eq!(
        canonical_hook_json(&value),
        r#"{"a":null,"b":[3,{"x":"é","y":1}],"d":true}"#
    );
}

#[test]
fn the_hash_is_the_same_for_definitions_that_differ_only_in_key_order() {
    let shuffled = reversed(&no_prod_psql());
    assert_ne!(stringify(&shuffled), stringify(&no_prod_psql()));
    let hash = Subject::new().hash();
    assert_eq!(Subject::of(&shuffled).hash(), hash);
    assert!(is_hook_digest(&hash), "{hash}");
}

#[test]
fn the_hash_changes_with_every_part_of_the_definition() {
    let base = Subject::new().hash();
    let command = |change: Json| json!({ "command": with(&no_prod_psql()["command"], change) });
    let env = |change: Json| json!({ "env": with(&no_prod_psql()["env"], change) });
    for change in [
        json!({ "id": "no-prod-psql-2" }),
        json!({ "event": ["tool.pre"] }),
        json!({ "match": { "kind": "execute", "tool": "*psql" } }),
        command(json!({ "program": "/opt/hooks/other.mjs" })),
        command(json!({ "args": ["--strict", "--x"] })),
        command(json!({ "interpreter": "nodejs" })),
        json!({ "timeout": 6 }),
        json!({ "payload": "full" }),
        env(json!({ "MODE": "audit" })),
        env(json!({ "TOKEN": { "secret": "other" } })),
        json!({ "enabled": false }),
        json!({ "coverage": "required" }),
    ] {
        let changed = Subject::of(&with(&no_prod_psql(), change.clone()));
        assert_ne!(changed.hash(), base, "{change}");
    }
}

#[test]
fn the_hash_changes_with_the_programs_bytes_its_interpreters_path_and_where_the_hook_is_declared() {
    let base = Subject::new().hash();
    let changed = |change: &dyn Fn(&mut Subject)| {
        let mut subject = Subject::new();
        change(&mut subject);
        subject.hash()
    };
    let bytes = hook_digest("#!/usr/bin/env node\nprocess.exit(0)\n");
    assert_ne!(changed(&|subject| subject.program_digest = Some(bytes.clone())), base);
    assert_ne!(
        changed(&|subject| subject.interpreter_path = Some("/usr/local/bin/node")),
        base
    );
    assert_ne!(changed(&|subject| subject.interpreter_path = None), base);
    let workflow_id = || "ai-sdlc".to_owned();
    let at_workflow = |subject: &mut Subject| {
        subject.origin = HookOrigin::Workflow {
            workflow_id: workflow_id(),
        };
    };
    assert_ne!(changed(&at_workflow), base);
    let at_node = |node_id: &'static str| {
        changed(&move |subject| {
            subject.origin = HookOrigin::Node {
                workflow_id: workflow_id(),
                node_id: node_id.to_owned(),
            };
        })
    };
    assert_ne!(at_node("build"), at_node("test"));
}

#[test]
fn the_hash_is_over_a_versioned_document_of_everything_that_is_trusted() {
    let subject = Subject::new();
    let document = hook_trust_document(subject.borrowed()).unwrap();
    assert_eq!(
        parse(&document).unwrap(),
        json!({
            "version": 1,
            "scope": "daemon",
            "sourceId": "daemon",
            "definition": to_value(&subject.definition),
            "programDigest": program(),
            "interpreterPath": "/usr/bin/node",
        })
    );
    assert_eq!(subject.hash(), hook_digest(&document));
}

#[test]
fn a_command_hook_needs_its_programs_digest_and_no_other_hook_has_one() {
    let mut subject = Subject::new();
    subject.program_digest = None;
    assert!(subject.refusal().contains("program digest"));
    subject.program_digest = Some("sha256:ABC".to_owned());
    assert!(subject.refusal().contains("sha256"));
    let web = json!({ "id": "web", "event": "run.finished", "http": { "url": "https://x.example/" } });
    let mut web = Subject::of(&web);
    web.interpreter_path = None;
    web.refusal();
    web.program_digest = None;
    assert!(is_hook_digest(&web.hash()));
}
