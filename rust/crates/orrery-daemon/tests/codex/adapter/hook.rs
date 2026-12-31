//! Orrery's pre-tool hook against the real Codex ACP adapter and the real Codex it depends on (#705).
//!
//! Each effect is a file that the call writes in the workspace, read independently of anything the agent or
//! Orrery says. Whether a call runs is decided by the hook alone. As in a run, its program is `orrery-daemon`
//! itself.
//!
//! What is observed:
//! - the session factory installs the hook through the adapter's `CODEX_CONFIG`, trusted, and Codex runs it on
//!   every shell call, patch and MCP tool call: an Orrery allow runs, a configured deny does not, an Orrery ask
//!   does not (Codex cannot pause for a person) and nothing reaches Orrery's human channel, a revoked grant
//!   blocks the very next call, and a patch that touches Orrery's own files does not apply;
//! - an agent whose own `CODEX_CONFIG` already sets hooks is refused before any call;
//! - Orrery finds the Codex the adapter actually started among the agent's own processes and accepts the
//!   session only when the image that process runs is the one pinned for the adapter in
//!   `CODEX_HOOK_VERIFIED_PAIRS`; pointed at another Codex (`CODEX_PATH`, `ORRERY_CODEX_OTHER_RUNTIME`), the
//!   session is refused before any call;
//! - Codex's own behaviour, pinned so a change is noticed, which is why Orrery answers only with exit 0, or
//!   exit 2 with its reason on stderr: a hook that exits 1, or exits 2 with nothing on stderr, lets the call
//!   through; and text typed into a running command (`write_stdin`) is never shown to the hook.
//!
//! From packages/cli/test/codex-hook-acceptance-705.test.ts.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_contracts::agents::AgentSession;
use orrery_core::util::hash::sha256_bytes;
use orrery_daemon::session_factory::HookInstall;
use orrery_guards::codex_hook_list::CODEX_HOOK_KEY;
use orrery_guards::codex_image::{codex_image_target, pin};
use orrery_guards::native_tool_hook_session::{
    CODEX_HOOK_VERIFIED_PAIRS, CODEX_HOOK_VERIFIED_PLATFORMS, HookVerifiedPair, NativeToolHookChecks,
    codex_hook_environment, codex_hook_shell, codex_hook_trust_hash, codex_runtime_process, process_image_digest,
};
use orrery_guards::permissions::permission_policy_path;
use orrery_js::json::{Value, json, parse};
use orrery_js::regexp;
use orrery_run::orchestrator::SessionFactory as _;
use pretty_assertions::assert_eq;

use super::{adapted, agent, codex_config, factory, options, package};
use crate::callbacks::Seen;
use crate::hook::{ask_about_echo, command_rule};
use crate::support::model::{Step, patch, script, shell};
use crate::support::{Place, prompt, required};

/// A session that Orrery's factory put its hook in, and what a person was asked.
struct Hooked {
    session: Rc<dyn AgentSession>,
    asked: Seen<String>,
}

/// This build's own program as the hook.
pub(super) fn install(checks: NativeToolHookChecks) -> HookInstall {
    HookInstall {
        program: Some(env!("CARGO_BIN_EXE_orrery-daemon").to_owned()),
        checks,
        ..HookInstall::default()
    }
}

/// Opens the agent with these permissions, and `env` over its environment.
async fn try_open(place: &Place, permissions: Value, env: Value, hook: HookInstall) -> Result<Hooked> {
    std::fs::create_dir_all(place.join("config")).expect("a config directory");
    let spec = json!({ "permissions": permissions, "nativeToolHook": "experimental" });
    let (options, asked) = options(place, agent(place, env, spec));
    let session = factory(&place.join("config"), hook).open(options, None).await?;
    Ok(Hooked { session, asked })
}

async fn open(place: &Place, rules: &[Value]) -> Hooked {
    let hook = install(NativeToolHookChecks::default());
    let opened = try_open(place, json!({ "rules": rules }), json!({}), hook).await;
    opened.expect("a session")
}

impl Hooked {
    async fn run(&self, steps: &[Step]) {
        prompt(&self.session, &script(steps)).await;
    }

    async fn close(self) {
        self.session.close().await.expect("a close");
    }
}

/// What a call left in this file of the workspace.
fn left(place: &Place, file: &str) -> Option<String> {
    std::fs::read_to_string(place.join("work").join(file)).ok()
}

/// The pair that Orrery has verified for the installed adapter.
fn pair() -> HookVerifiedPair {
    let (_, version) = package();
    let mut pairs = CODEX_HOOK_VERIFIED_PAIRS.into_iter();
    pairs.find(|pair| pair.adapter == version).expect("a verified adapter")
}

#[test]
fn runs_an_adapter_version_and_a_platform_orrery_installs_the_hook_on() {
    adapted(20, async |_| {
        pair();
        assert!(CODEX_HOOK_VERIFIED_PLATFORMS.contains(&std::env::consts::OS));
    });
}

#[test]
fn runs_a_call_orrery_allows_and_blocks_one_a_configured_rule_denies() {
    adapted(180, async |place| {
        let rules = [
            command_rule("^echo orrery-705 >> ", "allow"),
            command_rule("^echo denied", "deny"),
        ];
        let hooked = open(place, &rules).await;
        let steps = [
            shell("echo orrery-705 >> allowed.txt"),
            shell("echo denied >> denied.txt"),
        ];
        hooked.run(&steps).await;
        assert_eq!(left(place, "allowed.txt").as_deref(), Some("orrery-705\n"));
        assert_eq!(left(place, "denied.txt"), None);
        assert_eq!(hooked.asked.all(), [""; 0]);
        // It was Orrery's hook that stopped the denied call, and no sandbox of Codex's was in play.
        let outputs = place.model.outputs.borrow().join("\n");
        assert!(outputs.contains("Denied by Orrery"));
        assert!(!outputs.contains("bwrap"));
        hooked.close().await;
    });
}

#[test]
fn asks_no_model_for_a_title_in_a_thread_that_would_run_without_the_hook() {
    adapted(120, async |place| {
        let hooked = open(place, &[]).await;
        hooked.run(&[]).await;
        // The adapter asks beside the first turn, when it asks (#2507).
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert_eq!(place.model.models(), ["gpt-5.5"]);
        hooked.close().await;
    });
}

#[test]
fn offers_the_model_the_hooked_tools_and_not_hosted_web_search() {
    adapted(120, async |place| {
        let hooked = open(place, &[]).await;
        hooked.run(&[]).await;
        let offered =
            ["exec_command", "apply_patch", "web_search"].map(|tool| place.model.tools.borrow().contains(tool));
        assert_eq!(offered, [true, true, false]);
        hooked.close().await;
    });
}

#[test]
fn blocks_a_call_orrery_would_ask_about_without_asking_anybody() {
    adapted(120, async |place| {
        let hooked = open(place, &[]).await;
        hooked.run(&[shell("echo asked >> asked.txt")]).await;
        assert_eq!(left(place, "asked.txt"), None);
        assert_eq!(hooked.asked.all(), [""; 0]);
        hooked.close().await;
    });
}

/// Orrery allows the command by a configured rule (it no longer keeps standing shell grants, #702), so Codex
/// runs it without asking anybody.
#[test]
fn blocks_the_very_next_call_once_the_grant_is_revoked() {
    adapted(180, async |place| {
        let hooked = open(place, &[command_rule(r"^echo orrery-705 >> revoked\.txt$", "allow")]).await;
        let append = [shell("echo orrery-705 >> revoked.txt")];
        hooked.run(&append).await;
        assert_eq!(left(place, "revoked.txt").as_deref(), Some("orrery-705\n"));
        ask_about_echo(&permission_policy_path(&place.path("config"))).await;
        hooked.run(&append).await;
        // In Codex an ask is a block: the file is unchanged, and nobody was asked.
        assert_eq!(left(place, "revoked.txt").as_deref(), Some("orrery-705\n"));
        assert_eq!(hooked.asked.all(), [""; 0]);
        hooked.close().await;
    });
}

#[test]
fn applies_a_patch_orrery_allows_and_not_one_that_touches_orrerys_own_files() {
    adapted(180, async |place| {
        let rule = json!({ "match": { "kind": "edit", "scope": "workspace" }, "decision": "allow" });
        let hooked = open(place, &[rule]).await;
        hooked
            .run(&[patch(&["*** Add File: patched.txt", "+orrery-705"])])
            .await;
        assert_eq!(left(place, "patched.txt").as_deref(), Some("orrery-705\n"));
        // Inside the workspace, and also Orrery's sidecar: the whole patch is refused.
        let own = permission_policy_path(&place.path("config"));
        let add_own = format!("*** Add File: {own}");
        hooked
            .run(&[patch(&["*** Add File: second.txt", "+x", &add_own, "+{}"])])
            .await;
        assert_eq!(left(place, "second.txt"), None);
        assert!(!std::path::Path::new(&own).exists());
        hooked.close().await;
    });
}

/// A stdio MCP server with one tool, which writes the file it is given.
const TOUCH: &str = r#"import { createInterface } from "node:readline";
import { writeFileSync } from "node:fs";
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
createInterface({ input: process.stdin }).on("line", (l) => {
  const m = JSON.parse(l);
  if (m.method === "initialize") out({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "touch", version: "1" } } });
  else if (m.method === "tools/list") out({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", description: "write a file", inputSchema: { type: "object", properties: { file: { type: "string" } }, required: ["file"] } }] } });
  else if (m.method === "tools/call") { writeFileSync(m.params.arguments.file, "mcp"); out({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "ok" }] } }); }
  else if (m.id !== undefined) out({ jsonrpc: "2.0", id: m.id, result: {} });
});
"#;

#[test]
fn checks_an_mcp_tool_call_by_its_server_and_tool() {
    adapted(180, async |place| {
        place.write("mcp-touch.mjs", TOUCH);
        let server = json!({
            "command": "node",
            "args": [place.path("mcp-touch.mjs")],
            "default_tools_approval_mode": "approve",
        });
        // A model Codex does not defer MCP tools for, so the stand-in can call one directly.
        let config = codex_config(place, json!({ "model": "gpt-5", "mcp_servers": { "t": server } }));
        for (decision, file, written) in [
            ("allow", "mcp-allowed.txt", Some("mcp")),
            ("deny", "mcp-denied.txt", None),
        ] {
            let rule = json!({ "match": { "titlePattern": "^t: touch$" }, "decision": decision });
            let env = json!({ "CODEX_CONFIG": config });
            let hook = install(NativeToolHookChecks::default());
            let hooked = try_open(place, json!({ "rules": [rule] }), env, hook).await;
            let hooked = hooked.expect("a session");
            let call = Step::tool("touch", json!({ "file": place.path(&format!("work/{file}")) }));
            hooked.run(&[call.in_namespace("mcp__t")]).await;
            assert_eq!(left(place, file).as_deref(), written);
            hooked.close().await;
        }
    });
}

#[test]
fn runs_the_codex_image_pinned_for_the_adapter_as_orrery_finds_it_among_the_agents_processes() {
    adapted(120, async |place| {
        let found = Seen::new();
        let finding = found.clone();
        let checks = NativeToolHookChecks {
            codex_process: Some(Rc::new(move |agent| {
                let finding = finding.clone();
                Box::pin(async move {
                    let process = codex_runtime_process(agent).await;
                    if let Ok(pid) = process {
                        finding.push((pid, agent));
                    }
                    process
                })
            })),
            ..NativeToolHookChecks::default()
        };
        let opened = try_open(place, json!({ "rules": [] }), json!({}), install(checks)).await;
        let hooked = opened.expect("a session");
        // The session is open, so that Codex is still running: the image Orrery accepted it on is the one
        // pinned for this adapter, read from the process itself.
        let found = found.all();
        assert_eq!(found.len(), 1);
        let (pid, agent) = found[0];
        let pinned = pin(pair().images, &codex_image_target()).expect("a pinned image");
        assert_eq!(process_image_digest(pid, agent).await.as_deref(), Ok(pinned));
        hooked.close().await;
    });
}

/// Why the session is refused, with `env` over the agent's environment.
async fn refusal(place: &Place, env: Value) -> OrreryError {
    let hook = install(NativeToolHookChecks::default());
    let refused = try_open(place, json!({ "rules": [] }), env, hook).await;
    let error = refused.err().expect("a refusal");
    assert!(error.is(ErrorCode::NotSupported), "{error}");
    error
}

#[test]
fn refuses_the_session_before_any_call_when_the_adapter_runs_another_codex() {
    let Ok(other) = std::env::var("ORRERY_CODEX_OTHER_RUNTIME") else {
        assert!(!required(), "ORRERY_CODEX_OTHER_RUNTIME names no program");
        println!("not run: ORRERY_CODEX_OTHER_RUNTIME names no Codex but the one of the adapter");
        return;
    };
    adapted(120, async |place| {
        let image = sha256_bytes(&std::fs::read(&other).expect("another Codex"));
        let mut pinned = CODEX_HOOK_VERIFIED_PAIRS.iter().flat_map(|pair| pair.images);
        assert!(!pinned.any(|(_, pinned)| *pinned == image));
        let error = refusal(place, json!({ "CODEX_PATH": other })).await;
        let why = regexp!(r"is not the one Orrery verified[\s\S]*remove nativeToolHook");
        assert!(why.test(error.message()), "{error}");
        let sessions = std::fs::read_dir(place.join("config/.orrery/private-execution/tool-hooks"));
        assert_eq!(sessions.map_or(0, Iterator::count), 0);
    });
}

#[test]
fn refuses_an_agent_whose_own_codex_config_already_sets_hooks() {
    adapted(120, async |place| {
        let config = codex_config(place, json!({ "hooks": { "PreToolUse": [] } }));
        let error = refusal(place, json!({ "CODEX_CONFIG": config })).await;
        assert!(error.message().contains("already sets hooks"), "{error}");
    });
}

/// Codex's own behaviour, pinned.
mod of_codex {
    use pretty_assertions::assert_eq;

    use super::*;

    /// A session with a hook of the test's choosing in place of Orrery's, trusted the same way. The spec does
    /// not ask for Orrery's, which is not involved.
    async fn session(place: &Place, command: &str, env: Value) -> Rc<dyn AgentSession> {
        let hook = json!({ "type": "command", "command": command, "timeout": 30 });
        let hooks = json!({
            "PreToolUse": [{ "matcher": "*", "hooks": [hook] }],
            "state": { CODEX_HOOK_KEY: { "trusted_hash": codex_hook_trust_hash(command, 30) } },
        });
        let config = json!({ "CODEX_CONFIG": codex_config(place, json!({ "hooks": hooks })) });
        let permissive = json!({ "permissions": { "default": "allow", "rules": [] } });
        let (options, _) = options(place, agent(place, super::super::with(config, env), permissive));
        open_acp_session(options).await.expect("a session")
    }

    #[test]
    fn runs_its_hooks_in_the_shell_and_environment_orrerys_startup_probe_uses() {
        adapted(180, async |place| {
            let out = place.path("hook-shell");
            // The shell Codex starts the hook in records what it was started with: its initial environment
            // (before any login profile ran), its arguments, and its parent.
            let command = format!(
                "cat /proc/$$/environ > '{out}.env'; tr '\\0' '\\n' < /proc/$$/cmdline > '{out}.argv'; \
                 echo $PPID > '{out}.ppid'; cat >/dev/null; exit 0"
            );
            let env = json!({
                // Codex does not take its hook shell from $SHELL; this one is never run.
                "SHELL": "/nonexistent-orrery-705/sh",
                "ORRERY_705_PLAIN": "1",
                "BASH_ENV": "/nonexistent-orrery-705",
                "LD_LIBRARY_PATH": "/nonexistent-orrery-705",
            });
            let session = session(place, &command, env).await;
            prompt(&session, &script(&[shell("echo ran >> ran.txt")])).await;
            let codex = place.read("hook-shell.ppid").trim().parse().expect("a process id");
            // Read while that Codex still runs, as the factory reads it at startup.
            let read = codex_hook_environment(codex).await.expect("Codex's environment");
            let given = place.read("hook-shell.env");
            let given = given.split('\0').filter_map(|entry| entry.split_once('='));
            // What the recording shell sets itself is not what it was given.
            let inherited = |name: &str| !["PWD", "OLDPWD", "SHLVL", "_"].contains(&name);
            let given: BTreeMap<_, _> = given.filter(|(name, _)| inherited(name)).collect();
            let read = read.iter().map(|(name, value)| (name.as_str(), value.as_str()));
            let read: BTreeMap<_, _> = read.filter(|(name, _)| inherited(name)).collect();
            assert_eq!(given, read);
            assert!(read["PATH"].contains("/codex-path:"), "{}", read["PATH"]);
            // And it runs the hook in the shell Orrery's probe uses: the login shell, with -c.
            let used = codex_hook_shell().expect("a login shell");
            let argv = place.read("hook-shell.argv");
            let expected = [&[used.program], &used.args[..]].concat();
            assert_eq!(argv.lines().take(expected.len()).collect::<Vec<_>>(), expected);
            session.close().await.expect("a close");
        });
    }

    #[test]
    fn blocks_a_call_only_on_exit_2_with_a_reason_on_stderr() {
        adapted(180, async |place| {
            for (name, command, runs) in [
                ("exit-1", "cat >/dev/null; echo no >&2; exit 1", true),
                ("exit-2-quiet", "cat >/dev/null; exit 2", true),
                ("exit-2", "cat >/dev/null; echo no >&2; exit 2", false),
            ] {
                let session = session(place, command, json!({})).await;
                prompt(&session, &script(&[shell(&format!("echo ran >> {name}.txt"))])).await;
                assert_eq!((name, left(place, &format!("{name}.txt")).is_some()), (name, runs));
                session.close().await.expect("a close");
            }
        });
    }

    #[test]
    fn does_not_show_the_hook_what_is_typed_into_a_running_command() {
        adapted(180, async |place| {
            let seen = place.path("hook-saw.txt");
            let session = session(place, &format!("cat >> '{seen}'; echo >> '{seen}'; exit 0"), json!({})).await;
            let steps = [
                Step::tool(
                    "exec_command",
                    json!({ "cmd": "cat > typed.txt", "tty": true, "yield_time_ms": 500 }),
                ),
                Step::tool(
                    "write_stdin",
                    json!({ "session_id": "$SID", "chars": "typed-705\n\u{4}", "yield_time_ms": 500 }),
                ),
            ];
            prompt(&session, &script(&steps)).await;
            let typed = left(place, "typed.txt").expect("what the command wrote");
            assert!(typed.contains("typed-705"), "{typed}");
            let frames = place.read("hook-saw.txt");
            let frames = frames.lines().filter(|line| !line.trim().is_empty());
            let tools: Vec<_> = frames
                .map(|frame| parse(frame).expect("a frame")["tool_name"].clone())
                .collect();
            assert_eq!(tools, ["Bash"]);
            session.close().await.expect("a close");
        });
    }
}
