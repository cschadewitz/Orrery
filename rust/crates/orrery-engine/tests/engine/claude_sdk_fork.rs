//! Forking an earlier step's Claude Agent SDK session through a run (#1140): a step with `fork` branches
//! the session of node `from`'s completed step, at that step's start or end, in a git worktree of its
//! own; the run log says which session, step and point it branched. From
//! packages/engine/test/claude-sdk-fork-1140.test.ts. fork.rs has what a fork is decided by.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentRegistryConfig};
use orrery_core::config::parse_orrery_config;
use orrery_engine::workspace::{GitWorktreeProvider, GitWorktreeProviderOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::{stringify, to_value};
use orrery_model::features::only_features;
use orrery_model::{OrreryEventType, RunStatus, StepStatus};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::workspace::{LocalWorkspaceProvider, WorkspaceProvider};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::claude_sdk::ClaudeSdk;
use crate::fork::{FORKING, assert_refused, nested, of, secretive};
use crate::sessions::{assert_completed, payloads};
use crate::support::{Engine, workflow};

/// A variable that Cargo sets for each test. It stands for the secret `deploy-a`, because a test cannot
/// set one of its own.
const SECRET_VARIABLE: &str = "CARGO_MANIFEST_DIR";

fn git(cwd: &Path, args: &[&str]) -> String {
    let done = Command::new("git").args(args).current_dir(cwd).output().unwrap();
    assert!(done.status.success(), "git {args:?}: {done:?}");
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// The agents of a configuration and its secrets, on this machine.
fn registry(config: &Json) -> Rc<AgentRegistry> {
    let config = parse_orrery_config(config).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        roles: config.roles,
        capabilities: config.capabilities,
        secrets: config.secrets,
    };
    Rc::new(AgentRegistry::from_config(config, system_clock(), None, orrery_hosts::create_host).unwrap())
}

struct Lab {
    engine: Engine,
    claude: Rc<ClaudeSdk>,
    dir: TempWorkspace,
}

impl Lab {
    fn new(source: &str, provider: impl FnOnce(&TempWorkspace) -> Rc<dyn WorkspaceProvider>) -> Self {
        let dir = TempWorkspace::new();
        let repo = dir.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let author = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        let commit = ["commit", "-q", "--allow-empty", "-m", "init"];
        git(&repo, &[&author[..], &commit].concat());
        let agents = json!([{ "id": "claude", "command": "unused", "roles": ["coder"], "sessionMode": "per-run" }]);
        let deploy_a = json!({ "host": "local", "provider": "env", "name": SECRET_VARIABLE });
        let claude = ClaudeSdk::new();
        let engine = Engine::with([workflow(source)], |options| {
            options.agents = registry(&json!({ "secrets": { "deploy-a": deploy_a }, "agents": agents }));
            options.session_factory = claude.clone();
            options.workspace_provider = Some(provider(&dir));
            options.secret_use = Some(Rc::new(|_, _| Box::pin(async { Ok(()) })));
        });
        Lab { engine, claude, dir }
    }

    /// Each fork gets a worktree of the repository.
    fn with_worktrees(source: &str) -> Self {
        Self::new(source, |dir| {
            let host = Rc::new(LocalHost::new(orrery_model::LocalHost::new("local".to_owned())));
            Rc::new(GitWorktreeProvider::new(GitWorktreeProviderOptions {
                worktree_root: Some(dir.join("worktrees").display().to_string()),
                ..GitWorktreeProviderOptions::new(host, dir.join("repo").display().to_string())
            }))
        })
    }
}

/// The payloads of one step.
fn at_step(payloads: &[Json], step_run_id: &str) -> Vec<Json> {
    let of_step = payloads.iter().filter(|payload| payload["stepRunId"] == step_run_id);
    of_step.cloned().collect()
}

#[test]
fn branches_a_claude_session_at_a_steps_start_and_at_its_end_each_in_a_worktree_of_its_own() {
    let _on = only_features(&["session-fork"]);
    local(async {
        let lab = Lab::with_worktrees(FORKING);
        let state = lab.engine.start_and_run("forking", json!({})).await;
        assert_completed(&state);
        let run_id = &state.run.id;
        let implementing = of(&state, "impl");
        let reviews = [of(&state, "reviewStart"), of(&state, "reviewEnd")];

        let opened = payloads(&lab.engine, run_id, OrreryEventType::AgentSessionOpened).await;
        // plan and impl share the run's pooled session; each fork opens one of its own.
        assert_eq!(opened.len(), 3);
        let source = &opened[0];
        assert!(source["acpSessionId"].is_string(), "{source}");
        let repo = lab.dir.join("repo").display().to_string();
        assert_eq!(source["cwd"], repo);
        let started = payloads(&lab.engine, run_id, OrreryEventType::AgentTurnStarted).await;
        let completed = payloads(&lab.engine, run_id, OrreryEventType::AgentTurnCompleted).await;
        let start = at_step(&started, &implementing.id)[0]["forkPoint"].clone();
        let end = at_step(&completed, &implementing.id).pop().unwrap()["forkPoint"].clone();
        assert!(start.is_string() && end.is_string(), "{start} {end}");
        assert_ne!(start, end);
        // The first turn of the run began with nothing to fork.
        let first = &at_step(&started, &of(&state, "plan").id)[0];
        assert_eq!(first.get("forkPoint"), Some(&Json::Null));

        let forks = &opened[1..];
        for (fork, (point, at)) in forks.iter().zip([("start", &start), ("end", &end)]) {
            assert_eq!(
                fork["fork"],
                json!({
                    "fromStepRunId": implementing.id,
                    "fromSessionId": source["sessionId"],
                    "at": at,
                    "point": point,
                }),
            );
        }
        // The run's state says which step each fork branched, for the app to draw it beside it.
        for (step, point) in reviews.iter().zip(["start", "end"]) {
            assert_eq!(
                to_value(&step.forked_from),
                json!({ "stepRunId": implementing.id, "point": point }),
            );
        }
        assert_eq!(implementing.forked_from, None);
        // Never the run's checkout, never each other's.
        let cwds: Vec<&str> = forks.iter().map(|fork| fork["cwd"].as_str().unwrap()).collect();
        assert_eq!(HashSet::from([repo.as_str(), cwds[0], cwds[1]]).len(), 3);
        for (cwd, step) in cwds.iter().zip(reviews) {
            let own = lab.dir.join("worktrees").join("forks").join(&step.id);
            assert_eq!(Path::new(cwd), own);
            let branch = git(&own, &["symbolic-ref", "--short", "HEAD"]);
            assert_eq!(branch, format!("orrery/forks/{}", step.id));
        }

        // What each fork's Claude Code was asked for, and what it saw.
        let launches = lab.claude.fork_launches();
        let launched: Vec<&str> = launches.iter().map(|(cwd, _)| cwd.as_str()).collect();
        assert_eq!(launched, cwds);
        for ((_, argv), at) in launches.iter().zip([&start, &end]) {
            let point = format!("--resume-session-at={}", at.as_str().unwrap());
            assert!(argv.contains(&point), "{point}: {argv:?}");
        }
        let updates = payloads(&lab.engine, run_id, OrreryEventType::AgentUpdate).await;
        let [start_saw, end_saw] = reviews.map(|step| {
            let updates = at_step(&updates, &step.id);
            let updates = updates.iter().map(|payload| &payload["update"]);
            let said = updates.filter(|update| update["kind"] == "agent_message_chunk");
            said.filter_map(|update| update["text"].as_str()).collect::<String>()
        });
        assert!(start_saw.contains("hello plan"), "{start_saw}");
        assert!(!start_saw.contains("hello impl"), "{start_saw}");
        assert!(end_saw.contains("hello plan"), "{end_saw}");
        assert!(end_saw.contains("hello impl"), "{end_saw}");
        // Neither fork saw the other's turn.
        assert_eq!(end_saw.matches("history").count(), 1, "{end_saw}");
    });
}

#[test]
fn opens_no_forked_claude_session_where_the_local_workspace_gives_a_fork_no_checkout() {
    let _on = only_features(&["session-fork"]);
    local(async {
        let lab = Lab::new(FORKING, |dir| {
            Rc::new(LocalWorkspaceProvider::new(dir.join("repo").display().to_string()))
        });
        let state = lab.engine.start_and_run("forking", json!({})).await;
        let why = "no checkout of its own";
        assert_refused(&state, "reviewStart", ErrorCode::NotSupported, why);
        assert_eq!(lab.claude.forks(), 0);
    });
}

#[test]
fn opens_no_forked_claude_session_while_forking_is_still_incubating() {
    let _off = only_features(&[]);
    local(async {
        let lab = Lab::with_worktrees(FORKING);
        let state = lab.engine.start_and_run("forking", json!({})).await;
        assert_refused(&state, "reviewStart", ErrorCode::NotSupported, "incubating");
        assert_eq!(lab.claude.forks(), 0);
    });
}

#[test]
fn holds_a_claude_fork_whose_copied_history_carries_a_secret_the_forking_step_is_not_given() {
    let _on = only_features(&["session-fork"]);
    local(async {
        let lab = Lab::with_worktrees(&secretive());
        let state = lab
            .engine
            .start_and_run("forking", json!({ "token": "deploy-a" }))
            .await;
        assert_eq!(state.run.status, RunStatus::Failed);
        // impl's secret inputs gave it a session of its own, so forking at its start copies nothing: that
        // step opens a fresh session.
        assert_eq!(of(&state, "reviewStart").status, StepStatus::Completed);
        // Forking at its end would copy impl's turn: held, and no fork was launched for it.
        let why = "'impl', which had secret inputs";
        assert_refused(&state, "reviewEnd", ErrorCode::NotSupported, why);
        assert_eq!(lab.claude.forks(), 0);
        assert_eq!(lab.claude.fork_launches(), []);
        let opened = payloads(&lab.engine, &state.run.id, OrreryEventType::AgentSessionOpened).await;
        let forks: Vec<&Json> = opened.iter().filter_map(|payload| payload.get("fork")).collect();
        assert_eq!(forks.len(), 1);
        let from = &of(&state, "impl").id;
        assert_includes(
            forks[0],
            json!({ "fromStepRunId": from, "point": "start", "empty": true }),
        );
        let events = lab.engine.orchestrator.stores().events.read(&state.run.id).await;
        let events = stringify(&to_value(&events.unwrap()));
        let secret = std::env::var(SECRET_VARIABLE).unwrap();
        assert!(!events.contains(&secret), "{events}");
    });
}

#[test]
fn holds_a_fork_of_a_claude_session_that_was_itself_forked() {
    let _on = only_features(&["session-fork"]);
    local(async {
        let lab = Lab::with_worktrees(&nested());
        let state = lab.engine.start_and_run("forking", json!({})).await;
        // Its inherited history cannot be checked.
        let why = "inherited from another session";
        assert_refused(&state, "again", ErrorCode::NotSupported, why);
        // reviewStart and reviewEnd forked impl; the nested fork was never opened.
        assert_eq!(lab.claude.forks(), 2);
        assert_eq!(lab.claude.fork_launches().len(), 2);
    });
}
