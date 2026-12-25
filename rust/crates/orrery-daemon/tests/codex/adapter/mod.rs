//! Codex on the ACP route: the real Codex ACP adapter and the Codex it depends on, with the shared model
//! stand-in.
//!
//! `ORRERY_CODEX_ADAPTER` names the adapter's entry point, as `codex-hook-acceptance.yml` does with the pinned
//! one. Without it each test says that it was not run and passes, as the TypeScript suites are skipped, unless
//! `ORRERY_REQUIRE_INSTALLED_AGENTS` is set.
//!
//! Codex runs in the adapter's full-access mode, with no sandbox and no asks of its own, except in
//! [`installed_evidence`], which leaves all of that as a session gets it.

mod hook;
mod installed_evidence;
mod own_memory;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::silent_logger;
use orrery_contracts::acp::{PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::{AgentSpec, OpenSessionOptions};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::session_factory::{HookInstall, OrrerySessions, SessionLayout};
use orrery_js::json::{Value, json, parse, stringify};
use orrery_schema::Parse as _;

use crate::callbacks::Seen;
use crate::support::{KEY, Place, adapter, local_host, required};

/// Whether the adapter is here. Without it the test says that it was not run.
fn adapter_or_skip() -> bool {
    let here = adapter().is_some();
    if !here {
        assert!(!required(), "ORRERY_CODEX_ADAPTER names no program");
        println!("not run: ORRERY_CODEX_ADAPTER names no program");
    }
    here
}

/// A place whose `CODEX_HOME` is empty.
async fn bare_place() -> Place {
    let place = Place::new().await;
    std::fs::remove_file(place.join("codex-home/config.toml")).expect("the config.toml of a place");
    place
}

/// Runs a test on the adapter, whose Codex gets its settings from `CODEX_CONFIG` and none from its home.
fn adapted(seconds: u64, test: impl AsyncFnOnce(&Place)) {
    if !adapter_or_skip() {
        return;
    }
    orrery_testkit::local(async {
        let place = bare_place().await;
        let limit = Duration::from_secs(seconds);
        let ended = tokio::time::timeout(limit, test(&place)).await;
        ended.expect("the test took too long");
    });
}

/// The adapter's name and version, from its package.
fn package() -> (String, String) {
    let entry = PathBuf::from(adapter().expect("the pinned adapter"));
    let package = entry.ancestors().nth(2).expect("a package").join("package.json");
    let package = std::fs::read_to_string(package).expect("a package.json");
    let package = parse(&package).expect("JSON");
    let field = |name: &str| package[name].as_str().expect("text").to_owned();
    (field("name"), field("version"))
}

/// `more` in place of what `base` says, key by key.
fn with(mut base: Value, more: Value) -> Value {
    let more = more.as_object().expect("an object").clone();
    base.as_object_mut().expect("an object").extend(more);
    base
}

/// Codex pointed at the stand-in, with no sandbox and no approvals of its own, as `CODEX_CONFIG` takes it.
fn codex_config(place: &Place, more: Value) -> String {
    let provider = json!({
        "name": "standin",
        "base_url": place.model.url(),
        "wire_api": "responses",
        "env_key": KEY,
    });
    let config = json!({
        "model": "gpt-5.5",
        "model_provider": "standin",
        "model_providers": { "standin": provider },
        "sandbox_mode": "danger-full-access",
        "approval_policy": "never",
    });
    stringify(&with(config, more))
}

/// The agent, with `env` over its usual environment and `more` over its spec.
fn agent(place: &Place, env: Value, more: Value) -> AgentSpec {
    let usual = json!({
        "CODEX_CONFIG": codex_config(place, json!({})),
        // The adapter picks each turn's sandbox and approvals from its session mode, not from CODEX_CONFIG,
        // and starts in "Auto review" (a workspace sandbox, with Codex's own reviewer deciding escalations).
        // Full access leaves whether a call runs to Orrery's hook.
        "INITIAL_AGENT_MODE": "agent-full-access",
    });
    let spec = json!({
        "id": "codex",
        "command": "node",
        "args": [adapter()],
        "env": with(with(place.env(), usual), env),
    });
    AgentSpec::parse(&with(spec, more)).expect("an agent")
}

/// How to open it in the workspace. A person refuses whatever they are asked.
fn options(place: &Place, agent: AgentSpec) -> (OpenSessionOptions, Seen<String>) {
    let asked = Seen::new();
    let seen = asked.clone();
    let mut options = OpenSessionOptions::new(local_host(), agent, place.path("work"));
    options.ask_permission = Some(Rc::new(move |request: RequestPermissionRequest, _, _| {
        seen.push(request.tool_call.title().unwrap_or_default().to_owned());
        let mut offered = request.options.iter();
        let refusal = offered.find(|option| option.kind == PermissionOptionKind::RejectOnce);
        let refusal = refusal.map(|option| option.option_id.clone());
        Box::pin(async move { Ok(refusal) })
    }));
    options.handshake_timeout_ms = Some(60_000);
    (options, asked)
}

/// What a daemon whose configuration is in `config_dir` has loaded.
fn loaded(config_dir: &Path) -> LoadedConfig {
    LoadedConfig {
        config: parse_config(&json!({ "storeDir": ".orrery" })).expect("a config"),
        config_dir: crate::support::text(config_dir),
        config_file: None,
    }
}

/// `makeSessionFactory` of that daemon.
fn factory(config_dir: &Path, hook: HookInstall) -> OrrerySessions {
    let layout = SessionLayout::of(&loaded(config_dir));
    OrrerySessions::new(layout, "0.0.0", silent_logger(), None).installing(hook)
}
