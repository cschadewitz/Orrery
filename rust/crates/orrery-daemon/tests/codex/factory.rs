//! Orrery's session factory opening the Codex app-server driver (#1154): with Orrery's files bound by
//! the factory, a session runs a turn whose command Codex asks about and Orrery's answerer accepts,
//! and a workspace that holds Orrery's own files is refused, since Codex's sandbox could write them.
//!
//! From packages/cli/test/codex-app-server-factory-real-1154.test.ts.

use std::rc::Rc;

use orrery_base::{Result, silent_logger};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentRegistry, AgentSession, AskPermission, OpenSessionOptions};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::session_factory::{OrrerySessions, SessionLayout};
use orrery_js::json::json;
use orrery_js::regexp;
use orrery_run::orchestrator::SessionFactory;
use pretty_assertions::assert_eq;

use crate::callbacks::answering;
use crate::support::model::{Step, script};
use crate::support::{Place, failure, local_host, prompt, real};

/// A session in the workspace, opened by Orrery's own session factory, which binds Orrery's files
/// itself.
async fn open(place: &Place, config_dir: &str, ask: AskPermission) -> Result<Rc<dyn AgentSession>> {
    let config = json!({ "storeDir": ".orrery", "experimental": { "codex-app-server": true } });
    let loaded = LoadedConfig {
        config: parse_config(&config).expect("a config"),
        config_dir: place.path(config_dir),
        config_file: None,
    };
    let host = local_host();
    let agent = place.agent(json!({ "permissions": { "default": "ask" } }));
    let agents = AgentRegistry::default();
    agents.add_host(host.clone())?.add_agent(agent.clone())?;
    let factory = OrrerySessions::new(SessionLayout::of(&loaded), "1.2.3", Rc::new(agents), silent_logger());
    let mut options = OpenSessionOptions::new(host, agent, place.path("work"));
    options.logger = Some(silent_logger());
    options.ask_permission = Some(ask);
    factory.open(options, None).await
}

#[test]
fn runs_a_turn_whose_command_orrerys_answerer_accepts() {
    real(120, async {
        // Not under /tmp: Codex's workspace-write sandbox can write /tmp and $TMPDIR, so Orrery's
        // files there would overlap a writable root and the session would be refused (#1160).
        let place = Place::in_home().await;
        std::fs::create_dir(place.join("config")).expect("a config directory");
        let (accept, asked) = answering(|_| "accept");
        let session = open(&place, "config", accept).await.expect("a session");
        let touch = Step::tool(
            "exec_command",
            json!({
                "cmd": "touch made.txt",
                "sandbox_permissions": "require_escalated",
                "justification": "Orrery's factory test",
            }),
        );
        assert_eq!(
            prompt(&session, &script(&[touch])).await.stop_reason,
            StopReason::EndTurn
        );
        session.close().await.expect("a close");
        let asked = asked.all();
        let kinds: Vec<_> = asked.iter().map(|request| request.tool_call.kind()).collect();
        assert_eq!(kinds, [Some("execute")]);
        assert!(place.exists("work/made.txt"));
    });
}

#[test]
fn refuses_a_workspace_that_holds_orrerys_own_files_which_codexs_sandbox_could_write() {
    real(60, async {
        let place = Place::in_home().await;
        let (accept, _) = answering(|_| "accept");
        let error = failure(open(&place, "work", accept).await);
        assert_eq!(error.code().as_str(), "NOT_SUPPORTED");
        let why = regexp!("overlaps Orrery's protected .*Orrery refuses the session");
        assert!(why.test(error.message()), "{error}");
    });
}
