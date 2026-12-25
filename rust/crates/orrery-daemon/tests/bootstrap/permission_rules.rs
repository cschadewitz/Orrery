//! A workspace's permission rules from before the rename (#1813), over a start of the daemon. From
//! packages/cli/test/bootstrap.test.ts.
// rename-keep-start: workspaces from before the rename

use orrery_base::{ErrorCode, json};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_guards::permissions::{
    AlwaysDecision, PermissionEvalContext, PolicyLoad, RecordAlwaysOptions, SidecarLock, decide_permission,
    load_effective_permission_policy, permission_policy_path, record_always_decision,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_js::json::from_value;
use orrery_model::{AgentSpec, PermissionDecision};
use orrery_schema::Parse as _;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::{refused, text};

const LEGACY: &str = "orca.permissions.json";

fn request(dir: &TempWorkspace, name: &str) -> PolicyCall {
    let request = json!({
        "sessionId": "s",
        "toolCall": {
            "toolCallId": "t",
            "kind": "edit",
            "title": format!("Edit {name}"),
            "locations": [{ "path": text(dir.join(name)) }],
        },
        "options": [],
    });
    policy_call_from_acp(&from_value::<RequestPermissionRequest>(request).unwrap())
}

/// What a session reading `file` decides on an in-workspace edit, which the defaults allow.
async fn edit(dir: &TempWorkspace, file: &str, name: &str) -> PermissionDecision {
    let agent = AgentSpec::parse(&json!({ "id": "a", "command": "x" })).unwrap();
    let files = [file.to_owned()];
    let policy = load_effective_permission_policy(&agent.id, &agent.permissions, &files, PolicyLoad::default());
    let context = PermissionEvalContext {
        workspace_cwd: Some(text(dir.path())),
        protected_paths: None,
    };
    decide_permission(&policy.await.unwrap(), &request(dir, name), Some(&context))
}

async fn deny(dir: &TempWorkspace, file: &str, name: &str) {
    let options = RecordAlwaysOptions {
        file: file.to_owned(),
        agent_id: "a".to_owned(),
        request: request(dir, name),
        decision: AlwaysDecision::Deny,
        workspace_cwd: Some(text(dir.path())),
        expires_at: None,
        rules: None,
        now: None,
        lock: SidecarLock::default(),
    };
    record_always_decision(options).await.unwrap();
}

/// A managed update that fails starts the previous release again: 0.8 knows only the old name. The start
/// fails here on a workflow; the TypeScript's does on a plugin.
#[test]
fn are_still_all_enforced_by_the_previous_release_after_this_one_started_saved_a_denial_and_failed() {
    local(async {
        let dir = TempWorkspace::with_config("version: 1\nworkflows: [fails.yaml]\n");
        dir.write(
            "fails.yaml",
            "id: fails\nname: Fails\nstart: s\nnodes:\n  s: { type: start }\nedges: []\n",
        );
        let current = || permission_policy_path(&text(dir.path()));
        let legacy = text(dir.join(LEGACY));
        deny(&dir, &legacy, "one.ts").await;

        assert_eq!(edit(&dir, &current(), "one.ts").await, PermissionDecision::Deny);
        deny(&dir, &current(), "two.ts").await;
        let error = refused(&dir).await;
        assert!(error.is(ErrorCode::WorkflowInvalid), "{error:?}");

        assert_eq!(edit(&dir, &legacy, "one.ts").await, PermissionDecision::Deny);
        assert_eq!(edit(&dir, &legacy, "two.ts").await, PermissionDecision::Deny);
        assert_eq!(edit(&dir, &legacy, "three.ts").await, PermissionDecision::Allow);
        assert!(!dir.join("orrery.permissions.json").exists());
    });
}

#[test]
fn stop_the_start_when_the_two_names_hold_different_rules() {
    local(async {
        let dir = TempWorkspace::with_config("version: 1\n");
        dir.write("orrery.permissions.json", r#"{"version":1,"agents":{}}"#);
        dir.write(LEGACY, r#"{"version":1,"agents":{"a":{"rules":[]}}}"#);
        let error = refused(&dir).await;
        assert!(error.is(ErrorCode::ConfigInvalid), "{error:?}");
        // Before the store, too.
        assert!(!dir.join(".orrery").exists());
    });
}
// rename-keep-end
