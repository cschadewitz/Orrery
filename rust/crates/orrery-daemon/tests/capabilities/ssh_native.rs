//! Catalog MCP server delivery over a real SSH connection (#337): a throwaway loopback sshd, the real
//! `ssh` client and the default remote shell, with the scripted agent started on the SSH host. The agent
//! records each `session/new` it gets, so the test sees exactly which servers reached it, with which
//! command. Skipped without `/usr/sbin/sshd`, unless `ORRERY_REQUIRE_SSHD=1`.
//!
//! From packages/engine/test/capabilities-ssh-native-337.test.ts.

use orrery_base::{Json, json};
use orrery_contracts::agents::AgentHost as _;
use orrery_guards::capability_use::CapabilityUse;
use orrery_js::json::to_value;
use orrery_model::{OrreryEvent, RunState, RunStatus};
use orrery_testkit::{ScriptedAgent, TempWorkspace};
use pretty_assertions::assert_eq;

use crate::sshd::LoopbackSshd;
use crate::support::{Engine, assert_said, logged, scripted_agent, text, within_a_minute};

const WORKFLOW: &str = "
id: flow
name: Flow
start: s
nodes:
  s: { type: start }
  a:
    type: agent
    agent: { role: builder }
    prompt: build
    capabilities: { mcpServers: { enable: [tool] } }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
";

/// This machine as the SSH host `box`, and a workspace that both ends see.
struct Remote {
    host: Json,
    dir: TempWorkspace,
}

/// How a run went.
struct Ran {
    state: RunState,
    events: Vec<OrreryEvent>,
    /// Each `session/new` the agent got.
    sessions: Vec<Json>,
    /// The servers each use decision was about.
    asked: Vec<Vec<Use>>,
}

/// One use of a server, as the decision is asked about it.
#[derive(Debug, PartialEq)]
struct Use {
    id: String,
    host_id: String,
    trusted_executable: bool,
}

/// The use of `tool` on the SSH host, alone.
fn tool(trusted_executable: bool) -> Vec<Use> {
    vec![Use {
        id: "tool".to_owned(),
        host_id: "box".to_owned(),
        trusted_executable,
    }]
}

fn over_ssh(test: impl AsyncFnOnce(&Remote)) {
    let Some(sshd) = LoopbackSshd::start() else { return };
    let mut host = to_value(sshd.host().spec());
    host["id"] = "box".into();
    let dir = TempWorkspace::new();
    within_a_minute(test(&Remote { host, dir }));
}

impl Remote {
    /// Install a server there, and answer its path.
    fn installed(&self) -> String {
        text(&self.dir.script("tool-mcp", "exit 0"))
    }

    /// Run a step that selects the catalog's `tool`, which is `command` with this environment.
    async fn run(&self, command: &str, env: Json) -> Ran {
        let logs = TempWorkspace::new();
        let session_log = logs.join("sessions.jsonl");
        let mut agent = scripted_agent(&ScriptedAgent {
            id: Some("remote".to_owned()),
            roles: Some(vec!["builder".to_owned()]),
            session_log: Some(session_log.clone()),
            ..ScriptedAgent::default()
        });
        agent["hostId"] = "box".into();
        agent["mcpServers"] = json!([{ "name": "inline", "command": "inline-mcp" }]);
        agent["capabilities"] = json!({ "mcpServers": { "available": ["tool", "unused"] } });
        let servers = json!({ "tool": { "command": command, "env": env }, "unused": { "command": command } });
        let config = json!({
            "hosts": [{ "id": "local", "type": "local" }, self.host],
            "capabilities": { "mcpServers": servers },
            "agents": [agent],
        });
        let engine = Engine::new(&self.dir, &config, WORKFLOW);
        let (state, events) = engine.run().await;
        let used = |used: CapabilityUse| match used {
            CapabilityUse::McpServer(server) => Use {
                id: server.id,
                host_id: server.host_id,
                trusted_executable: server.trusted_executable,
            },
            CapabilityUse::Skill(skill) => panic!("asked about {skill:?}"),
        };
        let asked = engine.asked.take().into_iter();
        Ran {
            state,
            events,
            sessions: logged(&session_log),
            asked: asked.map(|uses| uses.into_iter().map(used).collect()).collect(),
        }
    }

    /// The one session of an agent that was given `tool` as `command`, with these variables.
    fn session(&self, command: &str, env: &str) -> Vec<Json> {
        vec![json!({
            "cwd": self.dir.path(),
            "mcpServers": [
                { "name": "inline", "command": "inline-mcp", "args": [], "env": [] },
                { "name": "tool", "command": command, "args": [], "env": [env] },
            ],
        })]
    }
}

#[track_caller]
fn assert_completed(ran: &Ran) {
    let run = &ran.state.run;
    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.error);
}

fn test_mode() -> Json {
    json!({ "TOOL_MODE": "test" })
}

#[test]
fn gives_the_agent_on_the_ssh_host_exactly_its_resolved_servers_checked_on_that_host() {
    over_ssh(async |remote| {
        let command = remote.installed();
        let ran = remote.run(&command, test_mode()).await;
        assert_completed(&ran);
        assert_eq!(ran.sessions, remote.session(&command, "TOOL_MODE"));
        // Taken at its word before the probe; then, as the SSH host found it, a file under a
        // world-writable temp directory is not a trusted executable (#337). Asked again after the
        // slot, at session/new and before the prompt.
        assert_eq!(
            ran.asked,
            [tool(true), tool(false), tool(false), tool(false), tool(false)]
        );
    });
}

#[test]
fn finds_an_administrator_owned_absolute_command_a_trusted_executable_on_the_ssh_host() {
    over_ssh(async |remote| {
        let ran = remote.run("/usr/bin/env", test_mode()).await;
        assert_completed(&ran);
        assert_eq!(ran.asked.last(), Some(&tool(true)));
        // Its own canonical spelling only.
        let other = remote.run("/usr/bin/../bin/env", test_mode()).await;
        assert_eq!(other.asked.last(), Some(&tool(false)));
    });
}

#[test]
fn refuses_the_step_when_the_command_is_not_on_the_ssh_host_before_the_agent_starts() {
    over_ssh(async |remote| {
        let missing = text(&remote.dir.join("not-installed-mcp"));
        let ran = remote.run(&missing, test_mode()).await;
        assert_eq!(ran.state.run.status, RunStatus::Failed);
        assert_eq!(ran.sessions, Vec::<Json>::new());
        assert_said(&ran.events, "MCP server 'tool' cannot start on host 'box'");
    });
}

#[test]
fn hands_the_agent_the_absolute_executable_it_found_on_the_ssh_hosts_path() {
    over_ssh(async |remote| {
        let command = remote.installed();
        let ran = remote.run("tool-mcp", json!({ "PATH": remote.dir.path() })).await;
        assert_completed(&ran);
        assert_eq!(ran.sessions, remote.session(&command, "PATH"));
    });
}
