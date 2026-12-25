//! #1933: the checks on hooks that see more than one file, the directories agents can write, and
//! the hooks a run uses. From packages/core/test/hooks-program-location-1933.test.ts and
//! hooks-config-1933.test.ts.

use orrery_base::{LocalBoxFuture, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::only_features;
use orrery_core::hooks::*;
use orrery_model::{OrreryConfig, WorkflowDefinition};
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;
use serde_json::Value;

fn config(raw: Value) -> OrreryConfig {
    parse_orrery_config(&raw).unwrap()
}

/// Each file here opts in itself, so no test changes what the process has on.
fn hooks_config(list: Value, sources: Value) -> Value {
    json!({
        "version": 3,
        "experimental": { "hooks": true },
        "secrets": {
            "hook-signing": { "host": "local", "provider": "env", "name": "HOOK_SIGNING" },
            "remote": { "host": "box", "provider": "env", "name": "REMOTE" },
        },
        "hosts": [{ "id": "local", "type": "local" }, { "id": "box", "type": "ssh", "host": "box.example" }],
        "hooks": { "sources": sources, "http": { "allowedUrls": ["https://hooks.example.com/*"] }, "list": list },
    })
}

fn every_source() -> Value {
    json!(["daemon", "workflow", "node"])
}

fn notify() -> Value {
    json!({
        "id": "notify-failures",
        "event": "run.finished",
        "match": { "outcome": ["failure", "cancelled"] },
        "http": { "url": "https://hooks.example.com/orrery", "signingKey": { "secret": "hook-signing" } },
        "timeout": 10,
    })
}

fn build_context() -> Value {
    json!({ "id": "build-context", "event": "prompt.pre", "command": { "program": "/opt/hooks/build-context.sh" } })
}

fn workflow(own: Value, review: Value) -> WorkflowDefinition {
    let raw = json!({
        "id": "ai-sdlc",
        "name": "AI SDLC",
        "version": "3",
        "start": "start",
        "capabilities": { "hooks": true },
        "hooks": own,
        "nodes": {
            "start": { "type": "start" },
            "review": { "type": "agent", "agent": { "role": "reviewer" }, "prompt": "review", "hooks": review },
            "done": { "type": "end" },
        },
        "edges": [{ "from": "start", "to": "review" }, { "from": "review", "to": "done" }],
    });
    let _on = only_features(&["hooks"]);
    WorkflowDefinition::parse(&raw).unwrap()
}

/// A file system without links, where every path is there.
struct NoLinks;

impl RealPathOf for NoLinks {
    fn real_path<'a>(&'a self, path: &'a str) -> LocalBoxFuture<'a, Result<String, Option<String>>> {
        Box::pin(async move { Ok(path.to_owned()) })
    }
}

async fn issues(config: &OrreryConfig, workflows: &[&WorkflowDefinition]) -> Vec<(String, String)> {
    let input = HookLoadInput {
        rules: hook_path_rules("linux"),
        real_path_of: &NoLinks,
        ..HookLoadInput::new(config, workflows, "/etc/orrery")
    };
    let found = hook_load_issues(&input).await.unwrap();
    found.into_iter().map(|issue| (issue.path, issue.message)).collect()
}

const INSIDE: &str = "the program's real path is inside workspace.root, which agents can write; keep hook programs where no agent can write";

#[tokio::test]
async fn a_whole_configuration_is_checked_where_it_is_loaded() {
    let hook =
        |id: &str, program: &str| json!({ "id": id, "event": "run.finished", "command": { "program": program } });
    let list = json!([hook("out", "/opt/hooks/ok.sh"), hook("in", "/etc/workspace/deny.sh")]);
    let mut raw = hooks_config(list, every_source());
    raw["workspace"] = json!({ "provider": "local", "root": "../workspace" });
    let found = issues(&config(raw), &[]).await;
    assert_eq!(found, [("hooks.list[1].command.program".to_owned(), INSIDE.to_owned())]);
}

#[tokio::test]
async fn the_hooks_of_a_workflow_and_its_nodes_are_checked_against_the_configuration() {
    let mut raw = hooks_config(json!([notify()]), every_source());
    raw["workspace"] = json!({ "provider": "local", "root": "/work" });
    let config = config(raw);
    let elsewhere = json!({ "id": "elsewhere", "event": "run.finished", "http": { "url": "https://other.example/x" } });
    let mut secret = build_context();
    secret["env"] = json!({ "A": { "secret": "missing" }, "B": { "secret": "remote" } });
    let server = json!({ "id": "server", "event": "tool.pre", "mcp": { "server": "absent", "tool": "check" } });
    let inside = json!({ "id": "inside", "event": "prompt.pre", "command": { "program": "/work/x.sh" } });
    let definition = workflow(json!([elsewhere, build_context()]), json!([secret, server, inside]));
    let found = issues(&config, &[&definition]).await;
    let paths: Vec<&str> = found.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "workflows.ai-sdlc.hooks[0].http.url",
            "workflows.ai-sdlc.nodes.review.hooks[0].env.A",
            "workflows.ai-sdlc.nodes.review.hooks[0].env.B",
            "workflows.ai-sdlc.nodes.review.hooks[1].mcp.server",
            "workflows.ai-sdlc.nodes.review.hooks[2].command.program",
        ]
    );
    assert_eq!(found[4].1, INSIDE);
}

fn roots(config: &OrreryConfig, options: HookRefusedRootsOptions<'_>) -> Vec<(String, String)> {
    let options = HookRefusedRootsOptions {
        rules: hook_path_rules("linux"),
        ..options
    };
    let roots = hook_refused_roots(config, &options).into_iter();
    roots.map(|root| (root.source, root.path)).collect()
}

fn root(source: &str, path: &str) -> (String, String) {
    (source.to_owned(), path.to_owned())
}

#[test]
fn agents_can_write_the_workspace_and_what_a_local_sandbox_lets_them() {
    let agent = |id: &str, path: &str| {
        json!({
            "id": id,
            "command": "x",
            "driver": "claude-agent-sdk",
            "claudeCode": { "settingSources": [], "sandbox": { "writePaths": [path] } },
        })
    };
    let mut remote = agent("b", "/srv/out");
    remote["hostId"] = json!("box");
    let config = config(json!({
        "hosts": [{ "id": "local", "type": "local" }, { "id": "box", "type": "ssh", "host": "box.example" }],
        "workspace": { "provider": "git-worktree", "repo": "../repo" },
        "agents": [agent("a", "/tmp/scratch"), remote],
    }));
    let extra = ["/extra".to_owned()];
    let options = HookRefusedRootsOptions {
        additional_directories: &extra,
        ..HookRefusedRootsOptions::new("/etc/orrery")
    };
    assert_eq!(
        roots(&config, options),
        [
            root("workspace.repo", "/etc/repo"),
            root("workspace.worktreeRoot", "/etc/repo-worktrees"),
            root("agents[0].claudeCode.sandbox.writePaths[0]", "/tmp/scratch"),
            root("additionalDirectories[0]", "/extra"),
        ]
    );
}

#[test]
fn a_workspace_on_another_machine_has_no_such_directory() {
    let config = config(json!({
        "hosts": [{ "id": "box", "type": "ssh", "host": "box.example" }],
        "workspace": { "provider": "local", "root": "/srv/work", "hostId": "box" },
    }));
    assert_eq!(roots(&config, HookRefusedRootsOptions::new("/etc/orrery")), []);
}

#[test]
fn a_kepler_task_directory_is_read_as_the_workspace_provider_reads_it() {
    let config = config(json!({ "workspace": { "provider": "kepler" } }));
    let task_dir = |env_task_dir: Option<&str>| {
        roots(
            &config,
            HookRefusedRootsOptions {
                env_task_dir: env_task_dir.map(str::to_owned),
                ..HookRefusedRootsOptions::new("/c")
            },
        )
    };
    assert_eq!(task_dir(Some("/task")), [root("workspace.taskDir", "/task")]);
    assert_eq!(task_dir(None), [root("workspace.taskDir", "/c")]);
}

#[test]
fn a_run_uses_the_daemons_hooks_then_the_workflows_then_its_nodes_by_sources() {
    let tests = json!({
        "id": "review-needs-tests",
        "event": "step.completing",
        "match": { "node": "review", "artifactKind": "review" },
        "command": { "program": "${ORRERY_HOOKS_DIR}/review-has-tests.py", "interpreter": "python3" },
        "onFailure": "continue",
    });
    let workflow = workflow(json!([tests]), json!([build_context()]));
    let refs = |config: &OrreryConfig| -> Vec<String> {
        let hooks = run_hooks(config.hooks.as_ref(), &workflow).into_iter();
        hooks.map(|hook| hook.r#ref).collect()
    };
    assert_eq!(
        refs(&config(hooks_config(json!([notify()]), every_source()))),
        [
            "daemon/notify-failures",
            "workflow/ai-sdlc/review-needs-tests",
            "node/ai-sdlc/review/build-context",
        ]
    );
    assert_eq!(
        refs(&config(hooks_config(json!([notify()]), json!(["daemon"])))),
        ["daemon/notify-failures"]
    );
    assert_eq!(refs(&config(json!({}))).len(), 2);
}
