//! #702: a rule with a lifetime must never be read by a released 0.7.x binary as a grant with no end.
//! Those releases read version 1 and strip `expiresAt`; this build writes any timed rule as version 3,
//! which they refuse.
//!
//! The released code runs in Node alone, so its answers are recorded, from its verbatim copy, for the
//! exact text this build writes (`rust/vectors/guards/permission-lifetime-rollback.rec.mjs`). Other text
//! has no recorded answer and fails here.
//!
//! Ported from packages/daemon/test/permission-lifetime-rollback.test.ts.

use orrery_base::ErrorCode;
use orrery_guards::permissions::{
    AlwaysDecision, PolicyLoad, RecordAlwaysOptions, ReplacePolicyOptions, SidecarLock, permission_policy_path,
    read_permission_policy_file, record_always_decision, replace_permission_policy_file,
};
use orrery_js::json as js;
use orrery_model::PermissionDecision;

use crate::common::*;

const HOUR: i64 = 60 * 60 * 1000;
/// `request` titles a call by its kind and path here.
const FETCH: (&str, &str) = ("fetch", "build.out");
const SECRET: (&str, &str) = ("edit", "secret.ts");

fn t0() -> i64 {
    at("2026-11-23T10:00:00.000Z")
}

fn workspace() -> (Dir, String) {
    let dir = Dir::new();
    let file = permission_policy_path(dir.path());
    (dir, file)
}

/// This build's "always" answer to one call, at `t0`.
async fn always(dir: &Dir, (kind, path): (&str, &str), decision: AlwaysDecision, lifetime: Option<i64>) {
    let answered = record_always_decision(RecordAlwaysOptions {
        file: permission_policy_path(dir.path()),
        agent_id: "claude".to_owned(),
        request: call(kind, &format!("{kind} {path}"), &[&dir.at(path)]),
        decision,
        workspace_cwd: Some(dir.path().to_owned()),
        expires_at: lifetime.map(|lifetime| orrery_js::date::to_iso_string(t0() + lifetime)),
        rules: None,
        now: Some(t0()),
        lock: SidecarLock::default(),
    })
    .await
    .expect("recorded");
    assert_eq!(answered.added.len(), 1);
}

fn version(file: &str) -> Value {
    js::parse(&read(file)).expect("JSON")["version"].clone()
}

/// What a released 0.7.x answers for a sidecar that holds exactly `text`.
#[track_caller]
fn released(text: &str) -> Value {
    let recorded = orrery_vectors::load("guards/permission-lifetime-rollback.released");
    let same = recorded.cases().iter().find(|case| case.input::<String>() == text);
    same.unwrap_or_else(|| panic!("nothing is recorded for {text}"))
        .answer
        .output()
}

/// What this build decides about a call at `now`, by the agent's default policy (no `default:`).
async fn decides(dir: &Dir, (kind, path): (&str, &str), now: i64) -> PermissionDecision {
    let clock = Hand::default();
    clock.0.set(now);
    let load = PolicyLoad {
        clock: Some(&clock),
        ..Default::default()
    };
    let file = permission_policy_path(dir.path());
    let policy = try_load("claude", json!({}), &[&file], load).await.expect("a policy");
    let call = call(kind, &format!("{kind} {path}"), &[&dir.at(path)]);
    decide(&policy, &call, dir.path())
}

#[tokio::test]
async fn a_timed_rule_is_refused_by_the_released_reader_which_then_asks_and_survives_the_round_trip() {
    local(async {
        let (dir, file) = workspace();
        // A permanent deny and a timed allow, both written by this build.
        always(&dir, SECRET, AlwaysDecision::Deny, None).await;
        assert_eq!(version(&file), 1);
        always(&dir, FETCH, AlwaysDecision::Allow, Some(HOUR)).await;
        assert_eq!(version(&file), 3);

        // 0.7.x reopening the workspace: the file is unreadable to it...
        let there = released(&read(&file));
        let refused = json!({ "refused": "CONFIG_INVALID" });
        assert_eq!(there["read"], refused);
        // ...so its session skips it and caps every later allow to ask: the timed allow is not a
        // permanent one there, and the floor's in-workspace edit allow is asked rather than given.
        assert_eq!(there["skipped"], json!(["orrery.permissions.json"]));
        assert_eq!(there["fetchBuildOut"], "ask");
        assert_eq!(there["editOther"], "ask");
        // Its writers cannot erase the lifetime: the replace guard refuses, and its "always"
        // append reads the file first, which throws as above.
        assert_eq!(there["replace"], refused);
        assert_eq!(there["unchanged"], true);

        // Back on this build: everything is still there, lifetime included.
        let doc = read_permission_policy_file(&file).await.expect("a document");
        let lifetimes: Vec<_> = doc.agents["claude"]
            .rules
            .iter()
            .map(|rule| rule.expires_at())
            .collect();
        assert_eq!(lifetimes, [None, Some("2026-11-23T11:00:00.000Z")]);
        assert_eq!(decides(&dir, FETCH, t0()).await, Allow);
        assert_eq!(decides(&dir, FETCH, t0() + HOUR).await, Ask);
        assert_eq!(decides(&dir, SECRET, t0()).await, Deny);
    })
    .await;
}

#[tokio::test]
async fn goes_back_to_version_1_when_the_last_timed_rule_is_removed_so_the_released_reader_reads_the_file_again() {
    local(async {
        let (dir, file) = workspace();
        always(&dir, FETCH, AlwaysDecision::Allow, Some(HOUR)).await;
        assert_eq!(version(&file), 3);
        // A client may still send the version it read; the writer stamps the one the content needs.
        let mut doc = js::to_value(&read_permission_policy_file(&file).await.expect("a document"));
        assert_eq!(doc["version"], 3);
        for rule in doc["agents"]["claude"]["rules"].as_array_mut().expect("rules") {
            let lifetime = rule.as_object_mut().expect("a rule").shift_remove("expiresAt");
            assert_eq!(lifetime, Some(json!("2026-11-23T11:00:00.000Z")));
        }
        replace_permission_policy_file(&file, &doc, ReplacePolicyOptions::default())
            .await
            .expect("replaced");
        assert_eq!(version(&file), 1);
        let there = released(&read(&file));
        assert_eq!(
            there["read"]["agents"]["claude"]["rules"].as_array().map(Vec::len),
            Some(1)
        );
    })
    .await;
}

#[tokio::test]
async fn refuses_a_version_1_file_carrying_a_lifetime_the_one_shape_the_released_reader_takes_as_permanent() {
    local(async {
        let (_dir, file) = workspace();
        let text = js::stringify(&json!({
            "version": 1,
            "agents": {
                "claude": {
                    "rules": [
                        {
                            "match": { "kind": "execute", "titlePattern": "^make$" },
                            "decision": "allow",
                            "expiresAt": "2000-01-01T00:00:00.000Z",
                        },
                    ],
                },
            },
        }));
        std::fs::write(&file, &text).expect("write");
        // The hazard, shown on the released reader: the lifetime is stripped and the grant stands.
        let there = released(&text);
        let granted = &there["read"]["agents"]["claude"]["rules"][0];
        assert_eq!(granted["decision"], "allow");
        assert_eq!(granted.get("expiresAt"), None);
        // This build refuses the file rather than agree with either reading.
        let refused = read_permission_policy_file(&file).await.unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
    })
    .await;
}
