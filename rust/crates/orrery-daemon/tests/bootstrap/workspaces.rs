//! The workspace provider that a configuration names. From packages/cli/test/bootstrap.test.ts, its cases
//! about `makeWorkspaceProvider`, which look at the provider's class: here a workspace is made with it.

use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{Json, SystemClock, json, node_path as path};
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_daemon::config_file::parse_config;
use orrery_daemon::workspaces::make_workspace_provider;
use orrery_hosts::local_host::LocalHost;
use orrery_model::{WorkItem, Workspace};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::workspace::ProvisionInput;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::program::Served;
use crate::{TINY, open, text};

/// The provider's name, and what it gives a run, of the request itself or of an item with this slug.
async fn provision(config_dir: &str, workspace: Json, item: Option<&str>) -> (String, Workspace) {
    let agents = AgentRegistry::new(Rc::new(SystemClock));
    let host = orrery_model::LocalHost::new("local".to_owned());
    agents.add_host(Rc::new(LocalHost::new(host))).unwrap();
    let config = parse_config(&json!({ "workspace": workspace })).unwrap();
    let provider = make_workspace_provider(&config, config_dir, &agents, None).unwrap();
    let item = item.map(|slug| {
        let [id, request, title, now] = ["wi_1", "req_1", "Title", "2026-11-01T00:00:00.000Z"].map(str::to_owned);
        WorkItem::new(id, request, slug.to_owned(), title, now.clone(), now)
    });
    let input = ProvisionInput {
        run_id: "run_1".to_owned(),
        workflow_id: "tiny".to_owned(),
        work_item: item,
        ..ProvisionInput::default()
    };
    (provider.name().to_owned(), provider.provision(input).await.unwrap())
}

#[test]
fn builds_each_provider_the_config_can_name_resolving_relative_paths_against_the_config_dir() {
    local(async {
        let made = async |workspace: Json| {
            let (name, made) = provision("/cfg", workspace, None).await;
            (name, made.cwd)
        };
        let expected = |name: &str, cwd: &str| (name.to_owned(), cwd.to_owned());
        assert_eq!(
            made(json!({ "provider": "local", "root": "sub" })).await,
            expected("local", &path::resolve(&["/cfg", "sub"]))
        );
        assert_eq!(
            made(json!({ "provider": "kepler", "taskDir": "/tasks/x" })).await,
            expected("kepler", "/tasks/x")
        );
        assert_eq!(
            made(json!({ "provider": "git-worktree", "repo": "repo", "worktreeRoot": "wt" })).await,
            expected("git-worktree", &path::resolve(&["/cfg", "repo"]))
        );
        // Absolute paths are kept as they are.
        assert_eq!(
            made(json!({ "provider": "git-worktree", "repo": "/abs/repo", "worktreeRoot": "/abs/wt" })).await,
            expected("git-worktree", "/abs/repo")
        );
    });
}

/// An item's worktree that is there already is used as it is, so this needs no repository.
#[test]
fn puts_the_worktrees_where_the_config_says() {
    local(async {
        let (config, elsewhere) = (TempWorkspace::new(), TempWorkspace::new());
        for (given, root) in [
            ("wt".to_owned(), config.join("wt")),
            (text(elsewhere.path()), elsewhere.path().to_owned()),
        ] {
            let there = root.join("login");
            std::fs::create_dir_all(&there).unwrap();
            let workspace = json!({ "provider": "git-worktree", "repo": "repo", "worktreeRoot": given });
            let (_, made) = provision(&text(config.path()), workspace, Some("login")).await;
            assert_eq!(made.cwd, text(there));
            assert_eq!(made.repo, Some(text(config.join("repo"))));
        }
    });
}

#[test]
fn uses_kepler_task_dir_then_the_config_dir_when_the_kepler_provider_names_no_task_dir() {
    let config = "version: 1\nworkflows: [tiny.yaml]\ntemplates: []\nworkspace: { provider: kepler }\n";
    let task = TempWorkspace::new();
    let workspace = TempWorkspace::with_config(config);
    workspace.write("tiny.yaml", TINY);
    let (task, config_dir) = (text(task.path()), text(workspace.path()));
    for (env, cwd) in [(&[("KEPLER_TASK_DIR", &*task)][..], &task), (&[], &config_dir)] {
        let served = Served::start(&workspace, env);
        let run_id = served.call("runs.admit", json!({ "workflowId": "tiny" }))["runId"].clone();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let run = served.call("runs.get", json!({ "runId": run_id }))["run"].clone();
            if run["status"] == json!("succeeded") {
                break;
            }
            assert!(Instant::now() < deadline, "{run}");
            std::thread::sleep(Duration::from_millis(20));
        }
        served.stopped();
        // The daemon does not say where a run works; its record does.
        local(async {
            let opened = open(&workspace).await.unwrap();
            let state = opened
                .app
                .orchestrator
                .get_state(run_id.as_str().unwrap())
                .await
                .unwrap();
            assert_eq!(state.run.workspace.cwd, *cwd);
            opened.close().await;
        });
    }
}
