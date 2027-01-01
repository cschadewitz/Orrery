//! packages/cli/test/serve-peers-wiring.test.ts: `serve`'s peer wiring (#1855). The stdio shim reaches the
//! daemon on loopback only, and is offered only where the owner opted in to it and to peer collaboration.

use std::cell::Cell;
use std::process::Command;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, OrreryError, Result, json};
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult, OpenSession,
    OpenSessionOptions,
};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::{FEATURES, FeatureStage, experimental_opt_ins, feature_warning, set_process_opt_ins};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::serve::loopback_endpoint;
use orrery_daemon::session_factory::{OrrerySessions, SessionLayout};
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::AgentSpec;
use orrery_run::orchestrator::SessionFactory as _;
use orrery_schema::Parse as _;
use orrery_testkit::{Lines, TempWorkspace, agents::ScriptedHost, local};
use pretty_assertions::assert_eq;

use crate::daemon::{in_workspace, ran};

const HERE: &str = "peers::child_says_whether_its_factory_offers_the_shim";
const CONFIG: &str = "ORRERY_TEST_SHIM_CONFIG";

#[test]
fn names_loopback_for_a_loopback_or_wildcard_listener_and_nothing_for_one_bound_elsewhere() {
    for (host, port, endpoint) in [
        ("127.0.0.1", 6722, Some("http://127.0.0.1:6722")),
        ("0.0.0.0", 1, Some("http://127.0.0.1:1")),
        ("localhost", 2, Some("http://127.0.0.1:2")),
        ("::1", 3, Some("http://[::1]:3")),
        ("[::]", 4, Some("http://[::1]:4")),
        ("100.64.0.7", 5, None),
        ("192.0.2.10", 6, None),
    ] {
        assert_eq!(loopback_endpoint(host, port).as_deref(), endpoint, "{host}");
    }
}

/// The peer tools' server as a session is given it, which no call reaches here.
struct Peers(LocalMcpServerInfo);

#[async_trait(?Send)]
impl LocalMcpServer for Peers {
    fn name(&self) -> &str {
        ORRERY_PEERS_SERVER
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.0
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &[]
    }
    async fn call(&self, _: &str, _: Json, _: AbortSignal, _: LocalMcpCallContext) -> Result<LocalMcpToolResult> {
        unreachable!("no session is open")
    }
}

/// Whether the daemon's session factory lets an agent without MCP over ACP have the shim.
fn offered(config: &Json) -> bool {
    let dir = TempWorkspace::new();
    let loaded = LoadedConfig {
        config: parse_config(config).unwrap(),
        config_dir: dir.path().to_str().unwrap().to_owned(),
        config_file: None,
    };
    // As the daemon does with the configuration it read.
    set_process_opt_ins(experimental_opt_ins(&to_value(&loaded.config)));
    let seen = Rc::new(Cell::new(None));
    let open: OpenSession = {
        let seen = seen.clone();
        Rc::new(move |options| {
            seen.set(Some(options.relay_local_only.is_some_and(|only| only.stdio_fallback)));
            Box::pin(async { Err(OrreryError::plain("stop after the open")) })
        })
    };
    let sessions = OrrerySessions::opening_with(SessionLayout::of(&loaded), "0.0.0", Lines::new(), None, open);
    let agent = AgentSpec::parse(&json!({ "id": "agent", "command": "agent-acp" })).unwrap();
    let mut options = OpenSessionOptions::new(ScriptedHost::new(|_| async {}), agent, &*loaded.config_dir);
    options.local_mcp_servers = Some(vec![Rc::new(Peers(LocalMcpServerInfo {
        name: ORRERY_PEERS_SERVER.to_owned(),
        version: "0.0.0".to_owned(),
    }))]);
    let error = local(sessions.open(options, None)).err().expect("nothing opens");
    assert_eq!(error.message(), "stop after the open");
    seen.get().expect("it opened")
}

/// Does nothing unless the test below started it, with the environment to read.
#[test]
fn child_says_whether_its_factory_offers_the_shim() {
    if let Ok(config) = std::env::var(CONFIG) {
        println!("offered: {}", offered(&parse(&config).unwrap()));
    }
}

#[test]
fn offers_the_shim_only_with_the_owners_opt_in_and_peer_collaboration_both() {
    const EXPERIMENTAL: &str = "ORRERY_EXPERIMENTAL";
    const INCUBATING: &str = "ORRERY_INCUBATING";
    let on = (EXPERIMENTAL, "peer-collaboration");
    let off = (EXPERIMENTAL, "");
    let shim = json!({ "peer-stdio-shim": true });
    let workspace = TempWorkspace::new();
    for (experimental, (name, value), offered) in [
        (Json::Null, on, false),
        (json!({}), on, false),
        (shim.clone(), on, true),
        // The opt-in alone does nothing while peer collaboration is off.
        (shim.clone(), off, false),
        // Both opted in by the configuration, as an owner turns them on.
        (
            json!({ "peer-collaboration": true, "peer-stdio-shim": true }),
            off,
            true,
        ),
        // Both named in the environment instead.
        (json!({}), (EXPERIMENTAL, "peer-collaboration,peer-stdio-shim"), true),
        // Never by the incubating switch, nor its catch-all, and never by another experimental flag.
        (shim, (INCUBATING, "peer-collaboration"), false),
        (json!({}), (INCUBATING, "all"), false),
        (json!({ "tailnet-hosts": true }), on, false),
    ] {
        let mut config = json!({});
        if !experimental.is_null() {
            config["experimental"] = experimental;
        }
        let mut child = in_workspace(Command::new(std::env::current_exe().unwrap()), &workspace);
        child.args(["--exact", HERE, "--nocapture"]).env(name, value);
        let (code, said, error) = ran(child.env(CONFIG, stringify(&config)));
        assert_eq!(code, Some(0), "{error}");
        assert!(
            said.contains(&format!("offered: {offered}\n")),
            "{config} with {name}={value}: {said}"
        );
    }
}

#[test]
fn the_shim_is_an_experimental_flag_the_configuration_takes_by_name() {
    let flag = FEATURES.iter().find(|flag| flag.name == "peer-stdio-shim").unwrap();
    assert_eq!((flag.stage, flag.issue), (FeatureStage::Experimental, 1855));
    let warning = feature_warning("peer-stdio-shim");
    for part in [
        "session token it can read",
        // Not only what the agent runs: every process of the same OS account is inside the boundary.
        "any other process running as the same OS account",
        "MCP over ACP needs no token",
    ] {
        assert!(warning.contains(part), "{part}");
    }
    let shim = json!({ "peer-stdio-shim": true });
    let config = parse_orrery_config(&json!({ "experimental": shim })).unwrap();
    assert_eq!(to_value(&experimental_opt_ins(&to_value(&config))), shim);
}
