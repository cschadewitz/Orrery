//! An owned local workspace never lets its path go to another host. From
//! packages/engine/test/owned-root-host.test.ts.

use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Result, json};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentRegistry, AgentRegistryConfig, ExecOptions, ExecResult, HostFileSystem,
    SpawnAgentOptions, SshTransport,
};
use orrery_core::config::parse_orrery_config;
use orrery_engine::orchestrator::Orchestrator;
use orrery_engine::workspace::{GitWorktreeProvider, GitWorktreeProviderOptions};
use orrery_hosts::create_host;
use orrery_model::{AgentSpec, HostSpec, RunOverrides, RunState, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_schema::Parse as _;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::sessions::{Sessions, assert_completed, end_turn, session};
use crate::support::{Engine, starting, workflow};

/// A host that counts what is started on it. Like one that a plugin puts around another, it is none of Orrery's own.
struct Watched {
    host: Rc<dyn AgentHost>,
    calls: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl AgentHost for Watched {
    fn id(&self) -> &str {
        self.host.id()
    }
    fn spec(&self) -> &HostSpec {
        self.host.spec()
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.host.fs()
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        self.calls.set(self.calls.get() + 1);
        self.host.spawn_agent(agent, options).await
    }
    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        self.calls.set(self.calls.get() + 1);
        self.host.exec(command, options).await
    }
    fn join_path(&self, parts: &[&str]) -> String {
        self.host.join_path(parts)
    }
    fn delivers_secrets(&self) -> bool {
        self.host.delivers_secrets()
    }
    fn ssh_transport(&self) -> Option<Rc<dyn SshTransport>> {
        self.host.ssh_transport()
    }
}

type BeforeTurn = Rc<dyn Fn(&AgentRegistry, usize)>;

struct Fixture {
    _repo: TempWorkspace,
    orchestrator: Rc<Orchestrator>,
    /// The type of the host each session was opened on.
    opened_on: Rc<RefCell<Vec<&'static str>>>,
    prompts: Rc<Cell<usize>>,
    /// What was started on the remote host.
    remote_calls: Rc<Cell<usize>>,
    options: StartRunOptions,
}

fn git(repo: &TempWorkspace, args: &[&str]) {
    let done = Command::new("git")
        .args(args)
        .current_dir(repo.path())
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
}

fn working(selector: &str) -> String {
    format!(
        "
id: work
name: Work
start: first
nodes:
  first: {{type: agent, agent: {selector}, prompt: go}}
  second: {{type: agent, agent: {selector}, prompt: again}}
  end: {{type: end}}
edges: [{{from: first, to: second}}, {{from: second, to: end}}]
"
    )
}

const PARENT: &str = "
id: parent
name: Parent
start: child
nodes:
  child: {type: subworkflow, workflow: work}
  end: {type: end}
edges: [{from: child, to: end}]
";

impl Fixture {
    fn new(selection: &str, inherited: bool) -> Self {
        Self::with(selection, inherited, true, Rc::new(|_, _| {}))
    }

    /// `before_turn` is called ahead of each turn, with its number from 1.
    fn with(selection: &str, inherited: bool, isolate_roots: bool, before_turn: BeforeTurn) -> Self {
        let repo = TempWorkspace::new();
        git(&repo, &["init", "-q", "-b", "main"]);
        let author = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"];
        git(
            &repo,
            &[&author[..], &["commit", "--allow-empty", "-qm", "base"]].concat(),
        );
        let overridden = selection == "override";
        let config = parse_orrery_config(&json!({
            "hosts": [
                { "id": "local", "type": "local" },
                { "id": "remote", "type": "ssh", "host": "unused.invalid" },
                { "id": "other-local", "type": "local" },
            ],
            "agents": [
                { "id": "remote-agent", "command": "unused", "hostId": "remote", "sessionMode": "per-run" },
                { "id": "local-agent", "command": "unused", "hostId": "local", "sessionMode": "per-run" },
                { "id": "other-agent", "command": "unused", "hostId": "other-local" },
            ],
            "roles": { "worker": if overridden { "local-agent" } else { "remote-agent" } },
        }))
        .unwrap();
        let config = AgentRegistryConfig {
            hosts: config.hosts,
            agents: config.agents,
            roles: config.roles,
            capabilities: config.capabilities,
            secrets: config.secrets,
        };
        let remote_calls = Rc::<Cell<usize>>::default();
        let calls = remote_calls.clone();
        let watched = move |spec: HostSpec| -> Rc<dyn AgentHost> {
            let remote = spec.id() == "remote";
            let host = create_host(spec);
            let calls = calls.clone();
            if remote { Rc::new(Watched { host, calls }) } else { host }
        };
        let agents = AgentRegistry::from_config(config, orrery_base::system_clock(), None, watched).unwrap();
        let agents = Rc::new(agents);
        let selector = match selection {
            "role" | "override" => "{role: worker}",
            "local" => "local-agent",
            "other-local" => "other-agent",
            _ => "remote-agent",
        };

        let opened_on = Rc::<RefCell<Vec<&'static str>>>::default();
        let prompts = Rc::<Cell<usize>>::default();
        let sessions = {
            let (opened_on, prompts, registry) = (opened_on.clone(), prompts.clone(), agents.clone());
            Sessions::new(move |options, n| {
                opened_on.borrow_mut().push(match options.host.spec() {
                    HostSpec::Local(_) => "local",
                    HostSpec::Ssh(_) => "ssh",
                });
                let mut session = session(options, n);
                let (prompts, registry, before_turn) = (prompts.clone(), registry.clone(), before_turn.clone());
                session.on_prompt = Some(Box::new(move |_, _| {
                    prompts.set(prompts.get() + 1);
                    before_turn(&registry, prompts.get());
                    Box::pin(async { end_turn() })
                }));
                Ok(session)
            })
        };
        let path = repo.path().to_str().unwrap().to_owned();
        let provider = GitWorktreeProvider::new(GitWorktreeProviderOptions {
            worktree_root: Some(repo.join("trees").to_str().unwrap().to_owned()),
            isolate_roots,
            ..GitWorktreeProviderOptions::new(agents.host("local").unwrap(), path)
        });
        let workflows = [workflow(&working(selector)), workflow(PARENT)];
        let engine = Engine::with(workflows, |options| {
            options.agents = agents;
            options.session_factory = sessions;
            options.workspace_provider = Some(Rc::new(provider));
        });
        let roles = IndexMap::from([("worker".to_owned(), "remote-agent".to_owned())]);
        Fixture {
            _repo: repo,
            orchestrator: engine.orchestrator,
            opened_on,
            prompts,
            remote_calls,
            options: StartRunOptions {
                overrides: overridden.then(|| RunOverrides {
                    roles: Some(roles),
                    ..RunOverrides::default()
                }),
                ..starting(if inherited { "parent" } else { "work" }, json!({}))
            },
        }
    }

    async fn run(&self) -> RunState {
        let run_id = self.orchestrator.start_run(self.options.clone(), None).await.unwrap();
        self.orchestrator.run(&run_id).await.unwrap()
    }
}

/// "refuses $selection host mismatch (inherited: $inherited) before any session or remote call"
fn refuses_a_host_mismatch(selection: &str) {
    for inherited in [false, true] {
        local(async {
            let fixture = Fixture::new(selection, inherited);
            let state = fixture.run().await;
            assert_eq!(state.run.status, RunStatus::Failed, "inherited: {inherited}");
            let mut states = Vec::new();
            for id in fixture.orchestrator.list_runs().await.unwrap() {
                states.push(fixture.orchestrator.get_state(&id).await.unwrap());
            }
            let mut errors = states.iter().filter_map(|state| state.run.error.as_ref());
            assert!(errors.any(|error| error.message.contains("matching supported local execution host")));
            if inherited {
                let child = states
                    .iter()
                    .find(|child| child.run.parent_run_id.as_ref() == Some(&state.run.id));
                let child = child.unwrap();
                assert_eq!(child.run.workspace, state.run.workspace);
                assert!(child.run.workspace.root_provisioning.is_some());
            }
            assert_eq!(*fixture.opened_on.borrow(), Vec::<&str>::new());
            assert_eq!(fixture.prompts.get(), 0);
            assert_eq!(fixture.remote_calls.get(), 0);
        });
    }
}

// A run on a checkout of its own is for Linux only: `available` of owned_root_worktree.rs.
#[cfg(target_os = "linux")]
#[test]
fn refuses_a_direct_host_mismatch_before_any_session_or_remote_call() {
    refuses_a_host_mismatch("direct");
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_a_role_host_mismatch_before_any_session_or_remote_call() {
    refuses_a_host_mismatch("role");
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_an_override_host_mismatch_before_any_session_or_remote_call() {
    refuses_a_host_mismatch("override");
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_another_local_host_before_any_session_or_remote_call() {
    refuses_a_host_mismatch("other-local");
}

#[cfg(target_os = "linux")]
#[test]
fn allows_matching_local_execution_and_pooled_reuse() {
    local(async {
        let fixture = Fixture::new("local", false);
        assert_completed(&fixture.run().await);
        assert_eq!(*fixture.opened_on.borrow(), ["local"]);
        assert_eq!(fixture.prompts.get(), 2);
    });
}

#[test]
fn preserves_existing_mixed_host_behavior_when_root_isolation_is_disabled() {
    local(async {
        let fixture = Fixture::with("direct", false, false, Rc::new(|_, _| {}));
        let state = fixture.run().await;
        assert_completed(&state);
        assert_eq!(state.run.workspace.root_provisioning, None);
        assert_eq!(*fixture.opened_on.borrow(), ["ssh"]);
        assert_eq!(fixture.prompts.get(), 2);
        // The fixture's session never starts a real SSH process.
        assert_eq!(fixture.remote_calls.get(), 0);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn rejects_a_host_replaced_by_ssh_even_with_the_same_id_before_returning_a_pooled_session() {
    rejects_a_host_replaced_by(|| {
        let spec = json!({ "id": "local", "type": "ssh", "host": "unused.invalid" });
        create_host(HostSpec::parse(&spec).unwrap())
    });
}

/// TypeScript asks `host instanceof LocalHost`, which such a host is not, whatever its spec says.
#[cfg(target_os = "linux")]
#[test]
fn rejects_a_host_replaced_by_one_that_only_says_that_it_is_this_machine() {
    rejects_a_host_replaced_by(|| {
        let host = create_host(HostSpec::parse(&json!({ "id": "local", "type": "local" })).unwrap());
        let calls = Rc::default();
        Rc::new(Watched { host, calls })
    });
}

#[cfg(target_os = "linux")]
fn rejects_a_host_replaced_by(other: fn() -> Rc<dyn AgentHost>) {
    local(async {
        let replace: BeforeTurn = Rc::new(move |agents, turn| {
            if turn == 1 {
                agents.add_host(other()).unwrap();
            }
        });
        let fixture = Fixture::with("local", false, true, replace);
        let state = fixture.run().await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let error = state.run.error.unwrap();
        assert!(
            error.message.contains("matching supported local execution host"),
            "{error:?}"
        );
        assert_eq!(fixture.opened_on.borrow().len(), 1);
        assert_eq!(fixture.prompts.get(), 1);
    });
}
