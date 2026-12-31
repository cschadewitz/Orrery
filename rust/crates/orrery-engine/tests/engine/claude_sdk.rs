//! Real sessions of the Claude Agent SDK route, over the repository's adapter. `claude` is the stand-in
//! (packages/agents/test/fixtures/claude-sdk-stand-in.mjs), which keeps each session's prompts, copies a
//! fork's transcript up to the point it names, and starts a role's subagent when asked.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result};
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_claude::launch::{ClaudeProbe, ClaudeSdkPreflight};
use orrery_claude::session::{ClaudeSdkSessionOptions, open_claude_sdk_session};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_js::json::parse;
use orrery_run::model::OpenSessionSubagent;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_testkit::{TempWorkspace, repository};

/// What a session was asked to open with.
pub struct Asked {
    pub fork: bool,
    pub subagents: Option<Vec<OpenSessionSubagent>>,
}

/// `openClaudeSdkSession` over the stand-in.
pub struct ClaudeSdk {
    dir: TempWorkspace,
    executable: String,
    /// Whether a session gets the step's peer tools; `None` in a test of something else.
    peers: Option<bool>,
    pub opened: RefCell<Vec<Asked>>,
}

impl ClaudeSdk {
    pub fn new() -> Rc<Self> {
        Rc::new(Self::make(None))
    }

    /// One whose sessions list their tools as they start, the peer tools among them if they get them.
    pub fn with_peers(offered: bool) -> Rc<Self> {
        Rc::new(Self::make(Some(offered)))
    }

    fn make(peers: Option<bool>) -> Self {
        let dir = TempWorkspace::new();
        let stand_in = repository().join("packages/agents/test/fixtures/claude-sdk-stand-in.mjs");
        let executable = dir.script("claude", &format!("exec node '{}' \"$@\"", stand_in.display()));
        std::fs::create_dir(dir.join("transcripts")).unwrap();
        ClaudeSdk {
            executable: executable.display().to_string(),
            dir,
            peers,
            opened: RefCell::default(),
        }
    }

    /// What every `claude` was started with, was told and was answered, a line each.
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("stand-in.log")).unwrap_or_default()
    }

    /// A workspace of no repository, next to the stand-in.
    pub fn workspace(&self) -> Rc<LocalWorkspaceProvider> {
        Rc::new(LocalWorkspaceProvider::new(self.dir.path().display().to_string()))
    }

    /// How many sessions were asked to branch another.
    pub fn forks(&self) -> usize {
        self.opened.borrow().iter().filter(|asked| asked.fork).count()
    }

    /// The directory and the arguments of each `claude` that was started to branch a session.
    pub fn fork_launches(&self) -> Vec<(String, Vec<String>)> {
        let log = self.log();
        let lines = log.lines().map(|line| parse(line).unwrap());
        let launches = lines.filter_map(|line| {
            let argv = line["argv"].as_array()?.iter();
            let argv: Vec<String> = argv.filter_map(Json::as_str).map(str::to_owned).collect();
            let forks = argv.iter().any(|arg| arg == "--fork-session");
            forks.then(|| (line["cwd"].as_str().unwrap().to_owned(), argv))
        });
        launches.collect()
    }
}

#[async_trait(?Send)]
impl SessionFactory for ClaudeSdk {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.opened.borrow_mut().push(Asked {
            fork: options.fork.is_some(),
            subagents: options.subagents.clone(),
        });
        let adapter = repository().join("packages/agents/src/claude-sdk-adapter.ts");
        let program = ClaudeAdapterProgram {
            program: "node".into(),
            args: vec!["--no-warnings".into(), adapter.display().to_string()],
            env: Vec::new(),
        };
        let in_dir = |name: &str| self.dir.join(name).display().to_string();
        let mut env = vec![
            ("PATH", std::env::var("PATH").unwrap_or_default()),
            ("STAND_IN_TRANSCRIPTS", in_dir("transcripts")),
            ("STAND_IN_LOG", in_dir("stand-in.log")),
        ];
        if self.peers.is_some() {
            env.push(("STAND_IN_MCP_EARLY", "orrery".to_owned()));
        }
        let mut peers = options.local_mcp_servers.unwrap_or_default();
        peers.retain(|server| self.peers == Some(true) && server.name() == ORRERY_PEERS_SERVER);
        let preflight = ClaudeSdkPreflight {
            executable: self.executable.clone(),
            probe: ClaudeProbe {
                version: "2.1.358".to_owned(),
                auth_method: "claude.ai".to_owned(),
                api_provider: "firstParty".to_owned(),
            },
            env: env.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
        };
        let host_id = options.host.id().to_owned();
        open_claude_sdk_session(ClaudeSdkSessionOptions {
            startup_timeout_ms: 10_000,
            exit_grace_ms: 2_000,
            fork: options.fork,
            on_session_continuity: options.on_session_continuity,
            subagents: options.subagents.unwrap_or_default(),
            on_permission: options.on_permission,
            ask_permission: options.ask_permission,
            peer_tools: peers.pop(),
            ..ClaudeSdkSessionOptions::new(program, options.agent, host_id, options.cwd, preflight)
        })
        .await
    }
}
