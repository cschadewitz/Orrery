//! The driver on an SSH host (#1166) against the real pinned `codex app-server`, over a real SSH
//! connection: a throwaway loopback sshd, the real `ssh` client and the default `bash -lc` remote
//! shell. Both ends are on this machine, so the "host" checks the real Codex package against
//! Orrery's own pins, and a process the remote side started can be checked gone. Skipped without
//! `/usr/sbin/sshd` too, unless `ORRERY_REQUIRE_SSHD=1`.
//!
//! From packages/cli/test/codex-app-server-ssh-real-1166.test.ts.

use std::rc::Rc;

use orrery_base::Promise;
use orrery_codex::codex_app_server_remote::CODEX_SSH_LAUNCH_VARIABLE;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::PromptOptions;
use orrery_js::json::json;
use pretty_assertions::assert_eq;

use crate::sshd::{LoopbackSshd, of_every_process};
use crate::support::model::{Step, script};
use crate::support::{Place, Updates, open, prompt, real, within};

/// Every process on this machine that carries a Codex launch marker.
fn marked() -> Vec<u32> {
    let marker = format!("{CODEX_SSH_LAUNCH_VARIABLE}=");
    let mut processes = of_every_process("environ");
    processes.retain(|(_, environment)| environment.contains(&marker));
    processes.into_iter().map(|(pid, _)| pid).collect()
}

#[test]
fn runs_a_scripted_turn_there_on_the_persons_own_codex_login_and_leaves_nothing_running() {
    real(120, async {
        let Some(sshd) = LoopbackSshd::start() else { return };
        let place = Place::in_home().await;
        let mut options = place.options();
        options.host = Rc::new(sshd.host());
        // As the factory gives them: this "host" shares Orrery's view of its files, so the roots
        // there are checked against them as on Orrery's own machine.
        options.protected_paths = vec![place.path("orrery-config")];
        let session = open(options).await;
        let updates = Updates::of(&session);
        let result = prompt(&session, &script(&[])).await;
        assert_eq!(result.stop_reason, StopReason::EndTurn);
        let events = updates.all();
        let messages = events
            .iter()
            .filter(|event| event.summary.kind == "agent_message_chunk");
        let texts: Vec<_> = messages.filter_map(|event| event.summary.text.as_deref()).collect();
        assert_eq!(texts.concat(), "done");
        assert_ne!(marked().len(), 0);
        session.close().await.expect("a close");
        let terminated = session.terminated().expect("a process of its own");
        terminated.await.expect("its end");
        assert_eq!(marked(), Vec::<u32>::new());
    });
}

#[test]
fn clears_the_workspace_there_of_what_a_cancelled_commands_sandbox_left() {
    real(120, async {
        let Some(sshd) = LoopbackSshd::start() else { return };
        let place = Place::in_home().await;
        let mut options = place.options();
        options.agent = place.agent(json!({ "permissions": { "default": "allow" } }));
        options.host = Rc::new(sshd.host());
        options.protected_paths = vec![place.path("orrery-config")];
        let session = open(options).await;
        let cmd = "echo started > started.txt; sleep 30";
        let step = Step::tool("exec_command", json!({ "cmd": cmd, "yield_time_ms": 25_000 }));
        let (asked, text) = (session.clone(), script(&[step]));
        let turn = Promise::spawn(async move { asked.prompt(text.into(), PromptOptions::default()).await });
        within(30, || place.exists("work/started.txt")).await;
        let made = [".agents", ".aws", ".codex", ".git"].map(|name| format!("work/{name}"));
        assert!(made.iter().all(|path| place.exists(path)));
        session.cancel().await.expect("a cancel");
        drop(turn.await);
        session.close().await.expect("a close");
        let left: Vec<_> = made.iter().filter(|path| place.exists(path)).collect();
        assert_eq!(left, Vec::<&String>::new());
        assert!(place.exists("work/started.txt"));
    });
}
