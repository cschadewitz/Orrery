//! Orrery's pre-tool hook on the Codex app-server route (#1161), against the real pinned
//! `codex app-server` and the shared model stand-in. The hook is the one the ACP route installs
//! (#705), unchanged: the same command, fail-closed line, trust hash, probe and context file,
//! installed here through Orrery's own `-c` session flags and checked with the app-server's
//! `hooks/list`. As in a run, its program is `orrery-daemon` itself. The cases are the ACP route's
//! acceptance cases that apply to this driver (MCP calls have their own suite, #1163):
//!
//! - Codex lists exactly Orrery's hook, trusted, and the session opens only once the hook has blocked
//!   the startup probe in the environment that app-server gives its hooks;
//! - a call Orrery allows runs, one a configured rule denies does not, one Orrery would ask about
//!   does not and nobody is asked, a rule added mid-session applies to the very next call, and a
//!   patch that touches Orrery's own files does not apply;
//! - hosted web search is not offered to the model;
//! - another hook beside Orrery's refuses the session before any thread starts.
//!
//! Codex's own runner still lets a call through when a hook fails to run; the fail-closed line
//! narrows that, as on the ACP route. Nothing here is a tier claim.
//!
//! From packages/cli/test/codex-app-server-hook-real-1161.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_daemon::codex_app_server_factory::codex_app_server_session_options;
use orrery_daemon::config_file::orrery_protected_paths;
use orrery_guards::native_tool_hook_session::{
    NativeToolHookChecks, NativeToolHookSession, NativeToolHookSessionOptions, NativeToolHookStatus,
};
use orrery_guards::permissions::{
    ReplacePolicyOptions, permission_policy_path, read_permission_policy_file, replace_permission_policy_file,
};
use orrery_js::json::{Value, json, stringify, to_value};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::model::{patch, script, shell};
use crate::support::{Place, local_host, prompt, real};

/// A session that Orrery's hook is installed in.
struct Hooked {
    session: Rc<dyn AgentSession>,
    hook: NativeToolHookSession,
    /// How often Codex asked Orrery, which here means a person.
    asked: Rc<Cell<usize>>,
}

/// Open it with the agent's `permissions`, and `args` for Codex.
async fn open(place: &Place, permissions: Value, args: &[&str]) -> Result<Hooked> {
    std::fs::create_dir(place.join("config")).expect("a config directory");
    let agent = place.agent(json!({ "permissions": permissions, "args": args }));
    let config_dir = place.path("config");
    let permission_files = vec![permission_policy_path(&config_dir)];
    let protected_paths = Some(orrery_protected_paths(&config_dir, ".orrery", None));
    let hook = NativeToolHookSession::new(NativeToolHookSessionOptions {
        agent_id: agent.id.clone(),
        permissions: agent.permissions.clone(),
        permission_files: permission_files.clone(),
        workspace_cwd: place.path("work"),
        additional_directories: Vec::new(),
        protected_paths: protected_paths.clone(),
        memory_tools: Vec::new(),
        peer_tools: Vec::new(),
        context_dir: place.path("config/hook-context"),
        runtime: env!("CARGO_BIN_EXE_orrery-daemon").to_owned(),
        signal: None,
        codex_config: None,
        keep_tool_call_telemetry: false,
        checks: NativeToolHookChecks::default(),
    });
    let asked = Rc::new(Cell::new(0));
    let mut options = OpenSessionOptions::new(local_host(), agent, place.path("work"));
    options.env = Some(hook.prepare().await?);
    options.permission_files = Some(permission_files);
    options.protected_paths = protected_paths;
    let counted = asked.clone();
    options.ask_permission = Some(Rc::new(move |_, _, _| {
        counted.set(counted.get() + 1);
        Box::pin(async { Ok(Some("decline".to_owned())) })
    }));
    let mut options = codex_app_server_session_options(&options, "0.0.0-test")?;
    options.native_tool_hook = Some(hook.codex_app_server()?);
    match open_codex_app_server_session(options).await {
        Ok(session) => {
            assert_eq!(hook.status(), NativeToolHookStatus::Codex);
            Ok(Hooked { session, hook, asked })
        }
        Err(refused) => {
            hook.cleanup().await?;
            Err(refused)
        }
    }
}

impl Hooked {
    async fn close(self) {
        self.session.close().await.expect("a close");
        self.hook.cleanup().await.expect("a cleanup");
    }
}

/// `decision` for the commands whose title matches `pattern`.
pub fn command_rule(pattern: &str, decision: &str) -> Value {
    json!({ "match": { "kind": "execute", "titlePattern": pattern }, "decision": decision })
}

/// Has Orrery ask about each `echo` from now on, by a rule in its live permission file.
pub async fn ask_about_echo(file: &str) {
    let policy = read_permission_policy_file(file).await.expect("a policy");
    let mut policy = to_value(&policy);
    let ask = json!({ "match": { "kind": "execute", "command": "echo" }, "decision": "ask" });
    policy["agents"] = json!({ "codex": { "rules": [ask] } });
    let replaced = replace_permission_policy_file(file, &policy, ReplacePolicyOptions::default()).await;
    replaced.expect("the policy with its rule");
}

#[test]
fn runs_a_call_orrery_allows_and_blocks_one_a_configured_rule_denies() {
    real(180, async {
        let place = Place::in_home().await;
        let rules = [
            command_rule("^echo orrery-1161 >> ", "allow"),
            command_rule("^echo denied", "deny"),
        ];
        let hooked = open(&place, json!({ "rules": rules }), &[]).await.expect("a session");
        let steps = [
            shell("echo orrery-1161 >> allowed.txt"),
            shell("echo denied >> denied.txt"),
        ];
        prompt(&hooked.session, &script(&steps)).await;
        assert_eq!(place.read("work/allowed.txt"), "orrery-1161\n");
        assert!(!place.exists("work/denied.txt"));
        assert_eq!(hooked.asked.get(), 0);
        let outputs = place.model.outputs.borrow().join("\n");
        assert!(outputs.contains("Denied by Orrery"));
        hooked.close().await;
    });
}

#[test]
fn offers_the_model_the_hooked_tools_and_not_hosted_web_search() {
    real(120, async {
        let place = Place::in_home().await;
        let hooked = open(&place, json!({ "rules": [] }), &[]).await.expect("a session");
        prompt(&hooked.session, &script(&[])).await;
        let offered =
            ["exec_command", "apply_patch", "web_search"].map(|tool| place.model.tools.borrow().contains(tool));
        assert_eq!(offered, [true, true, false]);
        hooked.close().await;
    });
}

#[test]
fn blocks_a_call_orrery_would_ask_about_without_asking_anybody() {
    real(120, async {
        let place = Place::in_home().await;
        let permissions = json!({ "default": "ask", "rules": [] });
        let hooked = open(&place, permissions, &[]).await.expect("a session");
        prompt(&hooked.session, &script(&[shell("echo asked >> asked.txt")])).await;
        assert!(!place.exists("work/asked.txt"));
        assert_eq!(hooked.asked.get(), 0);
        hooked.close().await;
    });
}

#[test]
fn blocks_the_very_next_call_once_a_rule_is_added_to_the_live_permission_file() {
    real(180, async {
        let place = Place::in_home().await;
        let rules = [command_rule(r"^echo orrery-1161 >> revoked\.txt$", "allow")];
        let hooked = open(&place, json!({ "rules": rules }), &[]).await.expect("a session");
        let append = script(&[shell("echo orrery-1161 >> revoked.txt")]);
        prompt(&hooked.session, &append).await;
        assert_eq!(place.read("work/revoked.txt"), "orrery-1161\n");
        ask_about_echo(&permission_policy_path(&place.path("config"))).await;
        prompt(&hooked.session, &append).await;
        assert_eq!(place.read("work/revoked.txt"), "orrery-1161\n");
        assert_eq!(hooked.asked.get(), 0);
        hooked.close().await;
    });
}

#[test]
fn applies_a_patch_orrery_allows_and_not_one_that_touches_orrerys_own_files() {
    real(180, async {
        let place = Place::in_home().await;
        let rule = json!({ "match": { "kind": "edit", "scope": "workspace" }, "decision": "allow" });
        let hooked = open(&place, json!({ "rules": [rule] }), &[]).await.expect("a session");
        let allowed = script(&[patch(&["*** Add File: patched.txt", "+orrery-1161"])]);
        prompt(&hooked.session, &allowed).await;
        assert_eq!(place.read("work/patched.txt"), "orrery-1161\n");
        let own = permission_policy_path(&place.path("config"));
        let add_own = format!("*** Add File: {own}");
        let touching = script(&[patch(&["*** Add File: second.txt", "+x", &add_own, "+{}"])]);
        prompt(&hooked.session, &touching).await;
        assert!(!place.exists("work/second.txt"));
        assert!(!std::path::Path::new(&own).exists());
        hooked.close().await;
    });
}

#[test]
fn refuses_the_session_when_another_hook_would_run_beside_orrerys() {
    real(120, async {
        let place = Place::in_home().await;
        let other = stringify("cat >/dev/null; exit 0");
        let setting =
            format!(r#"hooks.PostToolUse=[{{matcher="*",hooks=[{{type="command",command={other},timeout=30}}]}}]"#);
        let refused = open(&place, json!({ "rules": [] }), &["-c", &setting]).await;
        let error: OrreryError = refused.err().expect("a refusal");
        assert!(error.is(ErrorCode::NotSupported), "{error}");
        assert_includes(&error.details(), json!({ "setting": "hooks" }));
        let why = "Codex would run the hook postToolUse (sessionFlags)";
        assert!(error.message().contains(why), "{error}");
    });
}
