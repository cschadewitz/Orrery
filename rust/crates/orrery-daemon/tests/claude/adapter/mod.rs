//! Claude on the ACP route: the real Claude ACP adapter, which brings its own Claude Code (#704, #1134).
//!
//! `ORRERY_CLAUDE_ADAPTER` names the adapter's entry point, as `claude-hook-acceptance.yml` does with the
//! pinned one. Every call is one Bash command that appends a line to a marker file in the workspace. Claude
//! Code is told by its own user settings to allow exactly that command without asking: the natively
//! remembered grant that Orrery could not see before the hook. The marker's line count is the effect, read
//! independently of anything the agent or Orrery says.
//!
//! What is observed:
//! - a remembered call still goes through Orrery's policy, and once Orrery asks about it, refusing means it
//!   does not run;
//! - a hook that cannot start, crashes, exits with another code than 0 or 2, times out, or prints JSON that
//!   Claude Code cannot validate blocks the call (`onFailure: "block"`);
//! - stdout that is not JSON at all, with exit 0, is read as plain text and the call goes ahead. That is
//!   Claude Code's behaviour, pinned so a change is noticed; Orrery's own hook cannot produce it, because its
//!   output guard keeps anything but its answer off stdout and blocks instead, which is observed here too;
//! - the session's Claude Code names its process at session start, and Orrery, checking that this process is
//!   under the agent it started and hashing the image it runs, accepts the session only when that image is
//!   pinned in `CLAUDE_HOOK_VERIFIED_PAIRS`.
//!
//! From packages/cli/test/claude-hook-acceptance-704.test.ts, and `question` from
//! tools/test/claude-acp-question-1133.test.js.

mod hook;
mod mode;
mod question;
mod settings;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use orrery_acp::acp_session::open_acp_session;
use orrery_base::{Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, SessionMeta};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::session_factory::{HookInstall, OrrerySessions, SessionLayout};
use orrery_js::json::{Value, from_value, stringify};
use orrery_run::orchestrator::SessionFactory as _;
use orrery_testkit::Lines;

use crate::model::{bash, call};
use crate::people::Person;
use crate::place::{Place, agent, close, local_host, on, prompt, with};

const ADAPTER: &str = "ORRERY_CLAUDE_ADAPTER";

const DAEMON: &str = env!("CARGO_BIN_EXE_orrery-daemon");

/// The one command, which Claude Code's own settings allow.
const COMMAND: &str = "echo orrery-704 >> marker.txt";

/// Runs a test on the adapter that [`ADAPTER`] names, with Claude Code's remembered grant in place.
pub fn adapted(test: impl AsyncFnOnce(&Place)) {
    on(ADAPTER, &[], async |p| {
        remember(p, &json!({ "permissions": { "allow": [format!("Bash({COMMAND})")] } }));
        test(p).await;
    });
}

/// Claude Code's own user settings.
pub fn remember(p: &Place, settings: &Value) {
    p.write("claude-config/settings.json", &stringify(settings));
}

/// The adapter's own package directory.
pub fn package(p: &Place) -> PathBuf {
    Path::new(&p.program).ancestors().nth(2).unwrap().to_owned()
}

/// `makeSessionFactory` of a daemon whose configuration is in `config_dir`, whose hook is this build's own
/// program.
pub fn factory(config_dir: &str) -> OrrerySessions {
    let loaded = LoadedConfig {
        config: parse_config(&json!({})).unwrap(),
        config_dir: config_dir.to_owned(),
        config_file: None,
    };
    let hook = HookInstall {
        program: Some(DAEMON.to_owned()),
        ..HookInstall::default()
    };
    OrrerySessions::new(SessionLayout::of(&loaded), "0.0.0", Lines::new(), None).installing(hook)
}

/// The agent without Orrery's hook, with `more` over it.
pub fn plain(p: &Place, more: Value) -> Value {
    let spec = json!({
        "id": "claude",
        "command": "node",
        "args": [p.program],
        "env": p.env("claude-config"),
        "permissions": { "rules": [] },
    });
    with(spec, more)
}

/// The agent with Orrery's hook.
fn hooked(p: &Place, more: Value) -> Value {
    with(plain(p, json!({ "nativeToolHook": "experimental" })), more)
}

/// Permissions that let the one command run, by a rule of Orrery's.
fn permitting() -> Value {
    json!({ "permissions": { "rules": [rule("allow")] } })
}

/// A rule about commands that begin as the one command does.
fn rule(decision: &str) -> Value {
    json!({ "match": { "kind": "execute", "titlePattern": "^echo orrery-704" }, "decision": decision })
}

/// Permissions that decide every call this way.
fn always(decision: &str) -> Value {
    json!({ "permissions": { "default": decision, "rules": [] } })
}

/// How to open the agent in the workspace, where `person` is asked.
pub fn options(p: &Place, spec: &Value, person: &Rc<Person>) -> OpenSessionOptions {
    let mut options = OpenSessionOptions::new(local_host(), agent(spec), p.at("workspace"));
    options.ask_permission = person.ask();
    options.handshake_timeout_ms = Some(60_000);
    options
}

/// Opens it as a daemon with its configuration in `config_dir`.
async fn try_open_from(p: &Place, config_dir: &str, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
    factory(&p.at(config_dir)).open(options, None).await
}

async fn try_open(p: &Place, spec: &Value, person: &Rc<Person>) -> Result<Rc<dyn AgentSession>> {
    try_open_from(p, "orrery", options(p, spec, person)).await
}

pub async fn open(p: &Place, spec: &Value, person: &Rc<Person>) -> Rc<dyn AgentSession> {
    try_open(p, spec, person).await.expect("a session")
}

/// Opens the agent through the ACP client alone, with these Claude settings in the session's own tier.
async fn open_with(p: &Place, spec: &Value, person: &Rc<Person>, settings: Option<Value>) -> Rc<dyn AgentSession> {
    let mut options = options(p, spec, person);
    options.session_meta = settings.map(|settings| {
        let meta = json!({ "claudeCode": { "options": { "settings": settings } } });
        let meta: SessionMeta = Rc::new(move |_| {
            let meta = from_value(meta.clone()).unwrap();
            Box::pin(async { Ok(Some(meta)) })
        });
        meta
    });
    open_acp_session(options).await.expect("a session")
}

/// One turn in which the model calls the one command.
async fn mark(session: &Rc<dyn AgentSession>) {
    prompt(session, &bash(COMMAND)).await;
}

/// How often the one command ran.
fn marks(p: &Place) -> usize {
    match p.exists("workspace/marker.txt") {
        true => p.lines("workspace/marker.txt"),
        false => 0,
    }
}

/// One turn in which the model writes a file with its own tool.
async fn write(session: &Rc<dyn AgentSession>, path: &str, content: &str) {
    prompt(
        session,
        &call("Write", json!({ "file_path": path, "content": content })),
    )
    .await;
}
