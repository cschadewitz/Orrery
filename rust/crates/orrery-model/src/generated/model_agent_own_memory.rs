//! Generated from packages/core/src/model/agent-own-memory.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

orrery_schema::string_enum! {
    /// What project memory asks of an agent's own memory.
    pub enum AgentOwnMemoryMode {
        Off = "off",
        On = "on",
    }
}

orrery_schema::string_enum! {
    /// The switch Orrery set: Claude Code's settings layer that Orrery passes in `session/new`
    /// (`claude-code-settings`), Codex's `CODEX_CONFIG` (`codex-config`), or none, when the agent is
    /// one Orrery has no switch for or the switch could not be set.
    pub enum AgentOwnMemorySwitch {
        ClaudeCodeSettings = "claude-code-settings",
        CodexConfig = "codex-config",
        None = "none",
    }
}

/// What Orrery did about a session's own agent memory (`agent.session.opened`'s `ownMemory`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOwnMemoryRecord {
    /// What project memory asked for: the agent's `ownMemory`, `off` when it sets none.
    pub asked: AgentOwnMemoryMode,
    /// The agent's switch Orrery set, or `none`.
    pub switch: AgentOwnMemorySwitch,
    /// The value Orrery sent in that switch: what it requested, not what took effect. Absent with
    /// `switch: none`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent: Option<AgentOwnMemoryMode>,
    /// What Orrery can say about the agent's own memory in this session, which it never observes:
    /// `assumed-on` when it set no switch (whatever memory the agent keeps for itself is taken to
    /// be on), `unknown` when it sent one, since something Orrery does not read can still overrule
    /// it (Claude Code's managed policy settings, say). Neither value is evidence of what reached
    /// the model; nothing in this record is.
    pub effect: AgentOwnMemoryRecordEffect,
    /// Historical evidence, not an observation of this session: whether the adapter name and
    /// version reported at `initialize` are a pair Orrery's acceptance probes ran the switch on
    /// (`OWN_MEMORY_ACCEPTANCE_PAIRS` in `@orrery/agents`). Taken from what the adapter says of
    /// itself; the agent runtime behind the adapter, and its version, are not checked.
    pub acceptance_covered_adapter: bool,
    /// The adapter's name and version from `initialize`; absent when it reported none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_info: Option<AgentOwnMemoryRecordAgentInfo>,
}

impl AgentOwnMemoryRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(
        asked: AgentOwnMemoryMode,
        switch: AgentOwnMemorySwitch,
        effect: AgentOwnMemoryRecordEffect,
        acceptance_covered_adapter: bool,
    ) -> Self {
        Self {
            asked,
            switch,
            sent: None,
            effect,
            acceptance_covered_adapter,
            agent_info: None,
        }
    }
}

orrery_schema::string_enum! {
    /// What Orrery can say about the agent's own memory in this session, which it never observes:
    /// `assumed-on` when it set no switch (whatever memory the agent keeps for itself is taken to
    /// be on), `unknown` when it sent one, since something Orrery does not read can still overrule
    /// it (Claude Code's managed policy settings, say). Neither value is evidence of what reached
    /// the model; nothing in this record is.
    pub enum AgentOwnMemoryRecordEffect {
        AssumedOn = "assumed-on",
        Unknown = "unknown",
    }
}

/// The adapter's name and version from `initialize`; absent when it reported none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOwnMemoryRecordAgentInfo {
    pub name: String,
    pub version: String,
}

/// `AgentOwnMemoryModeSchema`
pub static AGENT_OWN_MEMORY_MODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 112);
/// `AgentOwnMemorySwitchSchema`
pub static AGENT_OWN_MEMORY_SWITCH_SCHEMA: Schema = Schema::at(&super::GRAPH, 113);
/// `AgentOwnMemoryRecordSchema`
pub static AGENT_OWN_MEMORY_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 120);
orrery_schema::parsed!(AgentOwnMemoryRecord, AGENT_OWN_MEMORY_RECORD_SCHEMA);
