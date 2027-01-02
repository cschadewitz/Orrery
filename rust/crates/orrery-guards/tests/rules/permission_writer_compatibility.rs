//! Version refusal is a property of the existing-file writer, not just its input parser.
//!
//! Ported from packages/agents/test/permission-writer-compatibility.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError};
use orrery_guards::permissions::{
    AlwaysDecision, RecordAlwaysOptions, ReplacePolicyOptions, SidecarLock, read_permission_policy_file,
    record_always_decision, replace_permission_policy_file,
};
use orrery_js::json::to_value;
use sha2::{Digest, Sha256};

use crate::common::*;

const FILE: &str = "orrery.permissions.json";

struct Fixture {
    dir: Dir,
    file: String,
    bytes: String,
}

fn revision(bytes: &str) -> Option<String> {
    Some(hex::encode(Sha256::digest(bytes)))
}

fn fixture(version: Value) -> Fixture {
    let dir = Dir::new();
    // Opaque synthetic restriction: this test does not establish a typed storage schema.
    let document = json!({ "version": version, "agents": {}, "strictRules": { "restriction": "must-survive" } });
    let bytes = format!("{document}\n");
    Fixture {
        file: dir.write(FILE, &bytes),
        dir,
        bytes,
    }
}

fn replacement() -> Value {
    json!({ "version": 1, "agents": {} })
}

/// A person's "always deny" for `agent_id`.
fn denying(agent_id: &str, file: &str) -> RecordAlwaysOptions {
    RecordAlwaysOptions {
        file: file.to_owned(),
        agent_id: agent_id.to_owned(),
        request: call("read", "Read", &[]),
        decision: AlwaysDecision::Deny,
        workspace_cwd: None,
        expires_at: None,
        rules: None,
        now: None,
        lock: SidecarLock::default(),
    }
}

/// A replace that may ask whether its caller still has the authority, and how often it did.
fn authorized(expected_revision: Option<String>) -> (ReplacePolicyOptions, Rc<Cell<usize>>) {
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    let options = ReplacePolicyOptions {
        expected_revision,
        authorize: Some(Rc::new(move || {
            count.set(count.get() + 1);
            Box::pin(async { Ok(()) })
        })),
        ..Default::default()
    };
    (options, asked)
}

#[tokio::test]
async fn the_existing_reader_and_append_writer_refuse_version_2_and_preserve_its_bytes() {
    local(async {
        let Fixture { dir: _dir, file, bytes } = fixture(json!(2));
        let refused = read_permission_policy_file(&file).await.unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
        let refused = record_always_decision(denying("synthetic-agent", &file))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
        assert_eq!(read(&file), bytes);
    })
    .await;
}

#[tokio::test]
async fn refuses_a_file_with_rules_for_an_agent_called_proto_and_leaves_them_in_it() {
    local(async {
        let dir = Dir::new();
        let deny = json!({ "match": { "kind": "read" }, "decision": "deny" });
        let bytes = format!(r#"{{"version":1,"agents":{{"other":{{"rules":[]}},"__proto__":{{"rules":[{deny}]}}}}}}"#);
        let file = dir.write(FILE, &bytes);
        let refused = read_permission_policy_file(&file).await.unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
        let why = "no agent can be called '__proto__': move these rules to the name the agent has now, or remove them";
        assert_eq!(refused.message(), format!("{file}: {why}"));
        let refused = record_always_decision(denying("other", &file)).await.unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
        assert_eq!(read(&file), bytes);
        // A person moves them, as for any file that cannot be read.
        let moved = json!({ "version": 1, "agents": { "constructor": { "rules": [deny] } } });
        replace_permission_policy_file(&file, &moved, ReplacePolicyOptions::default())
            .await
            .unwrap();
        let read = read_permission_policy_file(&file).await.unwrap();
        assert_eq!(to_value(&read.agents), moved["agents"]);
    })
    .await;
}

#[tokio::test]
async fn refuses_replacing_version_2_with_or_without_a_matching_revision() {
    local(async {
        for compare in [false, true] {
            let Fixture { dir, file, bytes } = fixture(json!(2));
            let (options, asked) = authorized(revision(&bytes).filter(|_| compare));
            let refused = replace_permission_policy_file(&file, &replacement(), options)
                .await
                .unwrap_err();
            assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
            assert_eq!(read(&file), bytes);
            let left: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(left, [FILE]);
            assert_eq!(asked.get(), 1);
        }
    })
    .await;
}

/// 3 is the rule-lifetime version and 4 the judged-rule version this writer reads and writes
/// (#702, #701), so they are not here.
#[tokio::test]
async fn preserves_an_unsupported_explicit_version() {
    local(async {
        for version in [json!(0), json!(5), json!("2"), json!("3"), json!("4"), Value::Null] {
            let Fixture { dir: _dir, file, bytes } = fixture(version.clone());
            let options = ReplacePolicyOptions {
                expected_revision: revision(&bytes),
                ..Default::default()
            };
            let refused = replace_permission_policy_file(&file, &replacement(), options)
                .await
                .unwrap_err();
            assert_eq!(refused.code(), &ErrorCode::ConfigInvalid, "{version}");
            assert_eq!(read(&file), bytes, "{version}");
        }
    })
    .await;
}

#[tokio::test]
async fn still_reports_stale_before_checking_document_compatibility() {
    local(async {
        let Fixture { dir: _dir, file, bytes } = fixture(json!(2));
        let options = ReplacePolicyOptions {
            expected_revision: Some(String::new()),
            ..Default::default()
        };
        let refused = replace_permission_policy_file(&file, &replacement(), options)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigStale);
        assert_eq!(read(&file), bytes);
    })
    .await;
}

#[tokio::test]
async fn retains_explicit_legacy_repair_and_replacement_behaviour() {
    local(async {
        for bytes in [
            "",
            "{",
            r#"{"version":1,"agents":"#,
            r#"{"agents":{}}"#,
            r#"{"version":1,"agents":{}}"#,
        ] {
            let dir = Dir::new();
            let file = dir.write(FILE, bytes);
            let (options, asked) = authorized(revision(bytes));
            replace_permission_policy_file(&file, &replacement(), options)
                .await
                .unwrap();
            let after = read_permission_policy_file(&file).await.unwrap();
            assert_eq!(to_value(&after), replacement(), "{bytes:?}");
            assert_eq!(asked.get(), 2, "{bytes:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn does_not_replace_a_document_when_original_authority_is_lost() {
    local(async {
        let Fixture { dir: _dir, file, bytes } = fixture(json!(2));
        let options = ReplacePolicyOptions {
            authorize: Some(Rc::new(|| {
                Box::pin(async { Err(OrreryError::plain("permissions.grant revoked")) })
            })),
            ..Default::default()
        };
        let refused = replace_permission_policy_file(&file, &replacement(), options)
            .await
            .unwrap_err();
        assert_eq!(refused.message(), "permissions.grant revoked");
        assert_eq!(read(&file), bytes);
    })
    .await;
}
