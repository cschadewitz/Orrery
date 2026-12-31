//! Each agent's own memory under project memory (#1399, experimental flag `project-memory`): which
//! agents have a switch for the memory they keep for themselves between sessions, how Orrery sets it,
//! and on which versions that was observed. The session factory applies it when the flag is on, and only
//! then; the engine records [`own_memory_record`] on the session's `agent.session.opened` event.
//!
//! Observed on the pinned pairs below with a scripted stand-in for the model
//! (`claude-own-memory-acceptance-1399.test.ts`, `codex-own-memory-acceptance-1399.test.ts`, and for the
//! Claude Agent SDK route `claude-sdk-acceptance-1120.test.ts`):
//!
//! - **Claude Code** (claude-agent-acp 0.109.1, Claude Code 2.1.330) keeps auto memory on by default,
//!   under its config directory per project, and puts that project's `MEMORY.md` in the first message of
//!   every new session. Orrery sets both of its switches in the settings layer it passes in
//!   `session/new` (`_meta.claudeCode.options.settings`, Claude Code's `--settings`):
//!   `autoMemoryEnabled`, and `CLAUDE_CODE_DISABLE_AUTO_MEMORY` in that layer's `env`. The variable
//!   alone is not enough: a user, project or local settings file's `env` replaces the one the process
//!   started with, and a variable set to `0` forces memory on over `autoMemoryEnabled`. The `--settings`
//!   layer outranks those three files and the agent's own environment, so the switch holds whatever they
//!   say, and whatever `claudeCode.settingSources` loads. Managed (policy) settings outrank it, and are
//!   an administrator's to set; Orrery does not read them. On the Claude Agent SDK route (SDK 0.3.357,
//!   Claude Code 2.1.357) Orrery passes the same settings in the SDK's `settings` option, which is that
//!   same `--settings` layer (#1585).
//! - **Codex** (codex-acp 2.18.0, Codex 0.180.0) ships its memories feature off; on, it puts the memory
//!   summary under its home (`memories_v2/memory_summary.md`) in every session's instructions. Orrery
//!   sets `features.memories` in the adapter's `CODEX_CONFIG`, which outranks `config.toml`. The adapter
//!   reads that variable once, when it starts, before it says who it is, so Orrery adds it to every
//!   agent it starts with project memory on; no other agent reads it. When the variable cannot be read
//!   and merged (it is a secret reference, is not a JSON object, or the agent runs on another host and
//!   does not set it itself, so what that host's own environment holds is unknown), Orrery leaves it as
//!   it is and records no switch.
//!
//! Instruction files (`CLAUDE.md`, `AGENTS.md`) are not touched: both agents read them either way, as
//! far as their own settings let them (`claudeCode.settingSources` without `project` leaves CLAUDE.md
//! out, as before). Agents Orrery has no switch for start as they always do, and the record says their
//! own memory is assumed on. Other versions of the two get the same switch, recorded as outside the
//! acceptance pairs.
//!
//! The record says what Orrery sent, never that it took effect: Orrery does not watch the agent's own
//! memory during a session, and something it does not read (Claude Code's managed policy settings) can
//! overrule the switch. So a switch sent is recorded with effect `unknown`.
//!
//! From packages/agents/src/agent-profiles/own-memory.ts.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{JsonObject, json};
use orrery_contracts::acp::Implementation;
use orrery_contracts::agents::SessionMeta;
use orrery_js::json::{parse, stringify};
use orrery_model::{
    AgentOwnMemoryMode, AgentOwnMemoryRecord, AgentOwnMemoryRecordAgentInfo, AgentOwnMemoryRecordEffect,
    AgentOwnMemorySwitch, AgentSpec, EnvValue,
};
use serde_json::Value;

use crate::claude_code_options::{CLAUDE_ADAPTER_NAMES, with_claude_code_options};

/// The names the Codex ACP adapter reports in `initialize`'s `agentInfo`.
pub const CODEX_ADAPTER_NAMES: [&str; 1] = ["@agentclientprotocol/codex-acp"];

const CODEX_CONFIG: &str = "CODEX_CONFIG";

/// An adapter version the acceptance probes ran the switches on, by the adapter's `initialize` name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnMemoryAcceptancePair {
    pub adapter: &'static str,
    pub version: &'static str,
    pub runtime: &'static str,
}

/// Historical evidence for those versions, not a check of any one session.
pub const OWN_MEMORY_ACCEPTANCE_PAIRS: [OwnMemoryAcceptancePair; 3] = [
    OwnMemoryAcceptancePair {
        adapter: "@agentclientprotocol/claude-agent-acp",
        version: "0.109.1",
        runtime: "Claude Code 2.1.330",
    },
    OwnMemoryAcceptancePair {
        adapter: "@agentclientprotocol/codex-acp",
        version: "2.18.0",
        runtime: "Codex 0.180.0",
    },
    // The Claude Agent SDK route (#1585): the SDK stands where the ACP route has its adapter.
    OwnMemoryAcceptancePair {
        adapter: CLAUDE_SDK_PACKAGE,
        version: "0.3.357",
        runtime: "Claude Code 2.1.357",
    },
];

/// The Claude Code settings that set its auto memory to `mode`, for the `--settings` layer.
pub fn claude_own_memory_settings(mode: AgentOwnMemoryMode) -> JsonObject {
    let on = mode == AgentOwnMemoryMode::On;
    let disable = if on { "0" } else { "1" };
    JsonObject::from_iter([
        ("autoMemoryEnabled".to_owned(), json!(on)),
        ("env".to_owned(), json!({ "CLAUDE_CODE_DISABLE_AUTO_MEMORY": disable })),
    ])
}

/// `CODEX_CONFIG` with Codex's memories feature set to `mode`, the rest of `base` kept as it is; `None`
/// when `base` is not a JSON object, or its `features` is not one.
pub fn codex_own_memory_config(base: Option<&str>, mode: AgentOwnMemoryMode) -> Option<String> {
    let mut config = match base {
        None | Some("") => JsonObject::new(),
        Some(base) => match parse(base) {
            Ok(Value::Object(config)) => config,
            _ => return None,
        },
    };
    let mut features = match config.get("features") {
        None | Some(Value::Null) => JsonObject::new(),
        Some(Value::Object(features)) => features.clone(),
        Some(_) => return None,
    };
    features.insert("memories".into(), json!(mode == AgentOwnMemoryMode::On));
    config.insert("features".into(), Value::Object(features));
    Some(stringify(&config))
}

/// The name the Claude Agent SDK route records for itself: there is no adapter, so the SDK Orrery runs
/// Claude Code through stands in its place, with its pinned version. That route sets the same
/// `--settings` switch, in the SDK's `settings` option (#1585).
pub const CLAUDE_SDK_PACKAGE: &str = "@anthropic-ai/claude-agent-sdk";

/// What [`own_memory_launch`] hands the session factory.
pub struct OwnMemoryLaunch {
    /// Variables to lay over the session's own overrides when the agent starts.
    pub env: IndexMap<String, String>,
    mode: AgentOwnMemoryMode,
    said: Rc<RefCell<Option<Implementation>>>,
}

impl OwnMemoryLaunch {
    /// Wraps the session's `session_meta` (or none) so it sets Claude Code's switch.
    pub fn session_meta(&self, inner: Option<SessionMeta>) -> SessionMeta {
        let (said, mode) = (Rc::clone(&self.said), self.mode);
        Rc::new(move |context| {
            let (said, inner) = (Rc::clone(&said), inner.clone());
            Box::pin(async move {
                let info = context.agent_info.clone();
                said.replace(info.clone());
                let meta = match inner {
                    Some(inner) => inner(context).await?,
                    None => None,
                };
                if !info.is_some_and(|info| CLAUDE_ADAPTER_NAMES.contains(&info.name.as_str())) {
                    return Ok(meta);
                }
                let settings =
                    JsonObject::from_iter([("settings".to_owned(), Value::Object(claude_own_memory_settings(mode)))]);
                with_claude_code_options(meta, settings).map(Some)
            })
        })
    }

    /// What was done, once the session is open; before that, as if the agent said nothing.
    pub fn record(&self) -> AgentOwnMemoryRecord {
        own_memory_record(self.mode, self.said.borrow().as_ref(), !self.env.is_empty())
    }
}

/// Sets an ACP agent's own memory to `mode` (the agent's `ownMemory`, `off` when unset) for one session.
/// `env` is what the session's overrides already hold; `daemon_env` is the daemon's own environment,
/// which the agent inherits on the daemon's own host (`local`) and not on another.
pub fn own_memory_launch(
    agent: &AgentSpec,
    mode: AgentOwnMemoryMode,
    local: bool,
    env: Option<&IndexMap<String, String>>,
    daemon_env: Option<&IndexMap<String, String>>,
) -> OwnMemoryLaunch {
    let of = |env: Option<&IndexMap<String, String>>| env.and_then(|env| env.get(CODEX_CONFIG)).cloned();
    // The variable the agent will start with, as far as Orrery can tell: the session's override, else
    // the agent's own literal value, else (on the daemon's host only) the daemon's.
    let base = match (of(env), agent.env.get(CODEX_CONFIG)) {
        (Some(value), _) => Some(Some(value)),
        (None, Some(EnvValue::SecretRef(_))) => None,
        (None, Some(EnvValue::String(own))) => Some(Some(own.clone())),
        (None, None) => local.then(|| of(daemon_env)),
    };
    let config = base.and_then(|base| codex_own_memory_config(base.as_deref(), mode));
    OwnMemoryLaunch {
        env: config
            .map(|config| (CODEX_CONFIG.to_owned(), config))
            .into_iter()
            .collect(),
        mode,
        said: Rc::default(),
    }
}

/// The record for a session whose agent said `agent_info` at `initialize`.
pub fn own_memory_record(
    mode: AgentOwnMemoryMode,
    agent_info: Option<&Implementation>,
    codex_config_set: bool,
) -> AgentOwnMemoryRecord {
    let name = agent_info.map_or("", |info| info.name.as_str());
    let switch = if CLAUDE_ADAPTER_NAMES.contains(&name) || name == CLAUDE_SDK_PACKAGE {
        AgentOwnMemorySwitch::ClaudeCodeSettings
    } else if CODEX_ADAPTER_NAMES.contains(&name) && codex_config_set {
        AgentOwnMemorySwitch::CodexConfig
    } else {
        AgentOwnMemorySwitch::None
    };
    let sent = switch != AgentOwnMemorySwitch::None;
    AgentOwnMemoryRecord {
        asked: mode,
        switch,
        sent: sent.then_some(mode),
        effect: if sent {
            AgentOwnMemoryRecordEffect::Unknown
        } else {
            AgentOwnMemoryRecordEffect::AssumedOn
        },
        acceptance_covered_adapter: sent
            && agent_info.is_some_and(|info| {
                OWN_MEMORY_ACCEPTANCE_PAIRS
                    .iter()
                    .any(|pair| pair.adapter == info.name && pair.version == info.version)
            }),
        agent_info: agent_info.map(|info| AgentOwnMemoryRecordAgentInfo {
            name: info.name.clone(),
            version: info.version.clone(),
        }),
    }
}
