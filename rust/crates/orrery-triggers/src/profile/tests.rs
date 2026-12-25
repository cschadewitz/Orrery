//! packages/engine/test/feedback-profile.test.ts: one accepted class, every other one refused with
//! its problem named, and a digest that moves exactly when something that decides what a run may do
//! moves.

use orrery_base::Json;
use orrery_js::json as js;
use orrery_model::permission::DEFAULT_PERMISSION_POLICY;
use orrery_model::permission_types::PermissionRule;
use orrery_model::{AGENT_SPEC_SCHEMA, WORKSPACE_PROVIDER_CONFIG_SCHEMA};
use pretty_assertions::{assert_eq, assert_ne};

use super::*;

fn words(argv: &[&str]) -> FeedbackArgv {
    argv.iter().map(|word| (*word).to_owned()).collect()
}

/// `AgentSpecSchema.parse({ ...agent, ...patch })`.
fn agent(patch: Json) -> AgentSpec {
    let mut spec = json!({ "id": "codex", "command": "/opt/codex/bin/codex", "driver": "codex-app-server" });
    let fields = spec.as_object_mut().unwrap();
    fields.extend(patch.as_object().unwrap().clone());
    AGENT_SPEC_SCHEMA.read(&spec).unwrap()
}

fn workspace(config: Json) -> WorkspaceProviderConfig {
    WORKSPACE_PROVIDER_CONFIG_SCHEMA.read(&config).unwrap()
}

/// `FeedbackProfileInput` with its values owned, so that a test can change one of them.
struct Given {
    platform: &'static str,
    workspace: WorkspaceProviderConfig,
    agent: Option<AgentSpec>,
    workflow: Option<FeedbackProfileWorkflow>,
    policy: PermissionPolicy,
    prepare: Option<FeedbackArgv>,
    verify: Vec<FeedbackArgv>,
}

fn given() -> Given {
    Given {
        platform: "linux",
        workspace: workspace(json!({ "provider": "git-worktree", "repo": "/srv/repo", "isolateRoots": true })),
        agent: Some(agent(json!({}))),
        workflow: Some(FeedbackProfileWorkflow {
            id: "address-feedback".to_owned(),
            revision: format!("sha256:{}", "a".repeat(64)),
        }),
        // Synthetic: the built-in defaults and nothing that allows a command.
        policy: PermissionPolicy {
            default: PermissionDecision::Ask,
            rules: DEFAULT_PERMISSION_POLICY.rules.clone(),
            ..PermissionPolicy::default()
        },
        prepare: Some(words(&["pnpm", "install", "--offline", "--frozen-lockfile"])),
        verify: vec![
            words(&["pnpm", "test"]),
            words(&["pnpm", "run", "lint", "--", "--max-warnings=0"]),
        ],
    }
}

fn check(patch: impl FnOnce(&mut Given)) -> FeedbackProfileResult {
    let mut given = given();
    patch(&mut given);
    check_feedback_profile(&FeedbackProfileInput {
        platform: given.platform,
        workspace: &given.workspace,
        agent_id: "codex",
        agent: given.agent.as_ref(),
        workflow: given.workflow.as_ref(),
        policy: &given.policy,
        prepare: given.prepare.as_ref(),
        verify: &given.verify,
    })
    .unwrap()
}

fn digest(patch: impl FnOnce(&mut Given)) -> String {
    match check(patch) {
        FeedbackProfileResult::Accepted { profile_digest } => profile_digest,
        FeedbackProfileResult::Unsupported { problems } => panic!("refused: {problems:?}"),
    }
}

fn problems(patch: impl FnOnce(&mut Given)) -> Vec<String> {
    match check(patch) {
        FeedbackProfileResult::Accepted { .. } => Vec::new(),
        FeedbackProfileResult::Unsupported { problems } => problems,
    }
}

fn with_agent(patch: Json) -> Vec<String> {
    problems(|given| given.agent = Some(agent(patch)))
}

fn rule(rule: Json) -> PermissionRule {
    js::from_value(rule).unwrap()
}

fn with_rule(extra: Json) -> Vec<String> {
    problems(|given| given.policy.rules.push(rule(extra)))
}

const NONE: [&str; 0] = [];

// The two digests are what the TypeScript answers for the same input.
#[test]
fn accepts_the_one_profile_class_and_digests_it() {
    assert_eq!(
        digest(|_| {}),
        "sha256:0bc6026ac8b16b7e235dd87b1e513a1178e610b5119d052c5f7594536fb049e9"
    );
    let other = digest(|given| {
        given.agent = Some(agent(json!({
            "args": ["-x"],
            "env": { "b": "1", "A": "2" },
            "codexExecGate": "off",
            "sessionMode": "per-run",
        })));
        given.workspace = workspace(json!({
            "provider": "git-worktree",
            "repo": "/srv/repo",
            "isolateRoots": true,
            "worktreeRoot": "/w",
            "allowedRefs": ["refs/heads/main"],
        }));
        given.policy.default = PermissionDecision::Deny;
        given.policy.rules = vec![rule(
            json!({ "match": { "kind": "execute", "command": "git push" }, "decision": "deny" }),
        )];
        given.prepare = None;
    });
    assert_eq!(
        other,
        "sha256:8c74010f9e093797f73b2603d90056d44b13a396e1b0f7f9f3faf4d9fdda4908"
    );
}

#[test]
fn refuses_anything_but_a_local_linux_git_worktree_workspace_with_isolated_roots() {
    let platform = problems(|given| given.platform = "darwin");
    assert_eq!(platform, ["the daemon runs on darwin, not Linux"]);
    let on = |config: Json| problems(|given| given.workspace = workspace(config));
    assert_eq!(
        on(json!({ "provider": "local" })),
        ["workspace.provider is local, not git-worktree"]
    );
    assert_eq!(
        on(json!({ "provider": "git-worktree", "repo": "/srv/repo", "isolateRoots": false })),
        ["workspace.isolateRoots is not true"]
    );
    let elsewhere = json!({
        "provider": "git-worktree",
        "repo": "/srv/repo",
        "isolateRoots": true,
        "hostId": "build-box",
    });
    assert_eq!(on(elsewhere), ["the workspace is on host build-box, not Orrery's own"]);
    let no_workflow = problems(|given| given.workflow = None);
    assert_eq!(no_workflow, ["the workflow is not configured"]);
}

#[test]
fn refuses_an_agent_that_is_not_codex_app_server_on_this_host_with_nothing_extra() {
    let unknown = problems(|given| given.agent = None);
    assert_eq!(unknown, ["no configured agent has id codex"]);
    for (patch, expected) in [
        (
            json!({ "driver": "acp" }),
            "agent codex is not on driver: codex-app-server",
        ),
        (
            json!({ "hostId": "build-box" }),
            "agent codex runs on host build-box, not Orrery's own",
        ),
        (
            json!({ "mcpServers": [{ "name": "fs", "command": "mcp-fs" }] }),
            "agent codex has MCP servers",
        ),
        (
            json!({ "env": { "A": "1", "TOKEN": { "secret": "gh" } } }),
            "agent codex reads secrets into TOKEN",
        ),
    ] {
        assert_eq!(with_agent(patch), [expected]);
    }
    let gated = with_agent(json!({ "codexExecGate": "experimental" }));
    let expected = "agent codex is on the exec gate route".to_owned();
    assert!(gated.contains(&expected), "{gated:?}");
}

#[test]
fn refuses_every_rule_that_would_allow_a_command_the_bindings_own_vectors_included() {
    for (matched, expected) in [
        (json!({ "kind": "execute" }), "a permission rule allows execute"),
        (
            json!({ "titlePattern": "^pnpm" }),
            "a permission rule allows any kind of call titled ^pnpm",
        ),
        (json!({ "kind": "fetch" }), "a permission rule allows fetch"),
        (json!({ "kind": "other" }), "a permission rule allows other"),
        (
            json!({ "kind": "read", "command": "pnpm" }),
            "a permission rule allows the command pnpm",
        ),
        // The exact-title rule enrollment used to write for a vector is a standing grant: refused.
        (
            json!({ "kind": "execute", "titlePattern": "^pnpm test$" }),
            "a permission rule allows execute titled ^pnpm test$",
        ),
    ] {
        assert_eq!(with_rule(json!({ "match": matched, "decision": "allow" })), [expected]);
    }
    assert_eq!(
        problems(|given| given.policy.default = PermissionDecision::Allow),
        ["the permission policy allows by default"]
    );
    assert_eq!(
        problems(|given| given.policy.commands_restricted = true),
        ["a permission file could not be read"]
    );
    // Denials and asks are always fine, command-word denials included.
    for denied in [
        json!({ "kind": "execute" }),
        json!({ "kind": "execute", "command": "git push" }),
    ] {
        assert_eq!(with_rule(json!({ "match": denied, "decision": "deny" })), NONE);
    }
}

#[test]
fn moves_the_digest_with_what_decides_a_run_and_not_with_a_literal_environment_value() {
    let base = digest(|_| {});
    let moved = [
        digest(|given| given.workflow.as_mut().unwrap().revision = format!("sha256:{}", "b".repeat(64))),
        digest(|given| given.agent = Some(agent(json!({ "command": "/other/codex" })))),
        digest(|given| {
            let config = json!({ "provider": "git-worktree", "repo": "/srv/other", "isolateRoots": true });
            given.workspace = workspace(config);
        }),
        digest(|given| {
            let read = json!({ "match": { "kind": "read" }, "decision": "allow" });
            given.policy.rules.push(rule(read));
        }),
        digest(|given| given.verify.truncate(1)),
        digest(|given| given.prepare = None),
    ];
    for other in moved {
        assert_ne!(other, base);
    }
    let with_env = |env: Json| digest(|given| given.agent = Some(agent(json!({ "env": env }))));
    assert_eq!(with_env(json!({})), base);
    assert_eq!(with_env(json!({ "MODE": "x" })), with_env(json!({ "MODE": "y" })));
    assert_ne!(with_env(json!({ "MODE": "x" })), base);
}
