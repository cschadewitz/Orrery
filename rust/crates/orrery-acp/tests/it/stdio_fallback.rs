//! From packages/agents/test/acp-stdio-fallback-1855.test.ts: the stdio stand-in for Orrery's own
//! servers (#1855). An agent without MCP over ACP is given a local server's `stdio_fallback` in
//! `session/new` (`orrery mcp --toolset peers`), with its environment redacted, only where the caller
//! opted in; an agent that takes the relay, or one the session does not accept, is never asked for it. It
//! is said to be served only once a listing made with its credential shows readiness, and released (its
//! token revoked) when none comes, or when the open fails. Synthetic values only.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_acp::open_acp_session;
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result};
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpStdioFallback, LocalMcpTool, LocalMcpToolResult,
    OpenSessionOptions, RelayLocalOnly,
};
use orrery_testkit::{TempWorkspace, local};
use serde_json::{Value, json};

use crate::common::{Here, open, options, scripted_agent};

const TOKEN: &str = "orsess1.stk_0000000000000000000000000A.synthetic-secret";

struct PeersServer {
    info: LocalMcpServerInfo,
    asked: Cell<usize>,
    stand_in: Rc<StandIn>,
}

struct StandIn {
    args: Vec<String>,
    env: IndexMap<String, String>,
    ready: bool,
    released: Cell<usize>,
}

#[async_trait(?Send)]
impl LocalMcpStdioFallback for StandIn {
    fn command(&self) -> &str {
        "/usr/bin/node"
    }
    fn args(&self) -> &[String] {
        &self.args
    }
    fn env(&self) -> &IndexMap<String, String> {
        &self.env
    }
    async fn served(&self, _timeout_ms: u64) -> Result<bool> {
        Ok(self.ready)
    }
    fn release(&self) {
        self.released.set(self.released.get() + 1);
    }
}

#[async_trait(?Send)]
impl LocalMcpServer for PeersServer {
    fn name(&self) -> &str {
        "orrery-peers"
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &[]
    }
    async fn call(&self, _: &str, _: Value, _: AbortSignal, _: LocalMcpCallContext) -> Result<LocalMcpToolResult> {
        Err(OrreryError::plain("not over the relay"))
    }
    fn has_stdio_fallback(&self) -> bool {
        true
    }
    async fn stdio_fallback(&self) -> Result<Option<Rc<dyn LocalMcpStdioFallback>>> {
        self.asked.set(self.asked.get() + 1);
        Ok(Some(self.stand_in.clone()))
    }
}

impl PeersServer {
    fn new(ready: bool) -> Rc<Self> {
        let args = ["/opt/orrery/cli.js", "mcp", "--toolset", "peers"];
        let env = [
            ("ORRERY_DAEMON_URL", "http://127.0.0.1:1"),
            ("ORRERY_SESSION_TOKEN", TOKEN),
        ];
        Rc::new(PeersServer {
            info: LocalMcpServerInfo {
                name: "orrery-peers".to_owned(),
                version: "test".to_owned(),
            },
            asked: Cell::new(0),
            stand_in: Rc::new(StandIn {
                args: args.map(str::to_owned).to_vec(),
                env: env
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .into_iter()
                    .collect(),
                ready,
                released: Cell::new(0),
            }),
        })
    }
}

#[derive(Clone, Copy)]
struct Case {
    mcp_over_acp: bool,
    accept: bool,
    opt_in: bool,
    ready: bool,
}

const CASE: Case = Case {
    mcp_over_acp: false,
    accept: true,
    opt_in: true,
    ready: true,
};

struct Opened {
    server: Rc<PeersServer>,
    /// What the session says it serves.
    served: Vec<String>,
    secrets: Vec<String>,
    /// The servers `session/new` named.
    given: Vec<Value>,
}

fn with_peers(case: Case, dir: &TempWorkspace) -> (OpenSessionOptions, Rc<PeersServer>) {
    let playbook = json!({ "mcpOverAcp": case.mcp_over_acp }).to_string();
    let log = dir.join("sessions.jsonl");
    let env = [
        ("ORRERY_PLAYBOOK_JSON", &*playbook),
        ("ORRERY_SESSION_LOG", log.to_str().unwrap()),
    ];
    let server = PeersServer::new(case.ready);
    let mut options = options(&Here::new(), scripted_agent(&env, &[]));
    options.cwd = dir.path().to_str().unwrap().to_owned();
    options.local_mcp_servers = Some(vec![server.clone()]);
    options.relay_local_only = Some(RelayLocalOnly {
        servers: vec!["orrery-peers".to_owned()],
        agent: Rc::new(move |_| case.accept),
        stdio_fallback: case.opt_in,
        stdio_fallback_confirm_ms: Some(10),
    });
    (options, server)
}

async fn opened(case: Case) -> Opened {
    let dir = TempWorkspace::new();
    let (mut options, server) = with_peers(case, &dir);
    let secrets: Rc<RefCell<Vec<String>>> = Rc::default();
    let told = secrets.clone();
    options.on_secret_values = Some(Rc::new(move |values| told.borrow_mut().extend_from_slice(values)));
    let session = open(options).await;
    let log = dir.read("sessions.jsonl");
    let first: Value = orrery_js::json::parse(log.lines().next().unwrap()).unwrap();
    let served = session.served_local_mcp_servers().unwrap();
    session.close().await.unwrap();
    Opened {
        server,
        served,
        secrets: secrets.take(),
        given: first["mcpServers"].as_array().unwrap().clone(),
    }
}

#[test]
fn gives_an_agent_without_mcp_over_acp_the_stand_in_and_redacts_its_environment() {
    local(async {
        let opened = opened(CASE).await;
        assert_eq!(opened.server.asked.get(), 1);
        assert_eq!(opened.served, ["orrery-peers"]);
        assert_eq!(
            opened.given,
            [json!({
                "name": "orrery-peers",
                "command": "/usr/bin/node",
                "args": ["/opt/orrery/cli.js", "mcp", "--toolset", "peers"],
                "env": ["ORRERY_DAEMON_URL", "ORRERY_SESSION_TOKEN"],
            })]
        );
        assert!(opened.secrets.iter().any(|secret| secret == TOKEN));
        assert_eq!(opened.server.stand_in.released.get(), 0);
    });
}

#[test]
fn offers_no_stand_in_unless_the_caller_opted_in_since_the_agent_would_see_its_credential() {
    local(async {
        let opened = opened(Case { opt_in: false, ..CASE }).await;
        assert_eq!(opened.server.asked.get(), 0);
        assert!(opened.served.is_empty() && opened.given.is_empty());
    });
}

#[test]
fn does_not_say_a_stand_in_is_served_until_it_is_ready_and_releases_one_that_is_not() {
    local(async {
        let opened = opened(Case { ready: false, ..CASE }).await;
        assert_eq!(opened.server.asked.get(), 1);
        assert_eq!(opened.given.len(), 1);
        assert_eq!(opened.given[0]["name"], "orrery-peers");
        assert!(opened.served.is_empty());
        assert_eq!(opened.server.stand_in.released.get(), 1);
    });
}

#[test]
fn releases_the_stand_in_when_the_open_fails_after_it_was_asked_for() {
    local(async {
        let dir = TempWorkspace::new();
        let (mut options, server) = with_peers(CASE, &dir);
        options.authorize_capability_delivery = Some(Rc::new(|| {
            Box::pin(async { Err(OrreryError::new(ErrorCode::Cancelled, "the open was cancelled")) })
        }));
        let error = open_acp_session(options).await.err().expect("a refusal");
        assert!(error.is(ErrorCode::Cancelled), "{error:?}");
        assert_eq!((server.asked.get(), server.stand_in.released.get()), (1, 1));
    });
}

#[test]
fn relays_to_an_agent_with_mcp_over_acp_and_never_asks_for_the_stand_in() {
    local(async {
        let opened = opened(Case {
            mcp_over_acp: true,
            ..CASE
        })
        .await;
        assert_eq!(opened.server.asked.get(), 0);
        assert_eq!(opened.served, ["orrery-peers"]);
        assert_eq!(opened.given.len(), 1);
        assert_eq!(
            (&opened.given[0]["name"], &opened.given[0]["type"]),
            (&json!("orrery-peers"), &json!("acp"))
        );
    });
}

#[test]
fn gives_nothing_to_an_agent_the_session_does_not_accept() {
    local(async {
        let opened = opened(Case { accept: false, ..CASE }).await;
        assert_eq!(opened.server.asked.get(), 0);
        assert!(opened.served.is_empty() && opened.given.is_empty());
    });
}
