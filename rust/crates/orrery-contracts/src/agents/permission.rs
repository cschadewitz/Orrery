//! What a session records of a permission decision, and the paths it protects, from
//! packages/agents/src/permissions.ts. The policy itself is in `orrery-guards`.

use super::model::{JudgedKind, PermissionBasis, PermissionRuleLayer};
use super::tool_hooks::ToolHookEntry;

/// Orrery's own files, which a session refuses to the agent whatever its policy says (C4-01).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProtectedPaths {
    /// An agent may read these, but never edit, write, move or delete them.
    pub read_only: Vec<String>,
    /// An agent may not touch these at all, reads included: credentials and key material.
    pub no_access: Vec<String>,
    /// Directories inside a read-only path that are the agent's after all, and so the policy's to
    /// decide: the store's `work/` and `program/`, where Orrery's own workflows have agents write
    /// their deliverables when the store sits in the workspace. Each is placed by its parent, so a
    /// link standing in its place does not carry the rest of the store with it.
    pub agent_areas: Option<Vec<String>>,
}

/// What decided a permission, as `agent.permission.rule` records it (#702).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRuleRecord {
    pub basis: PermissionBasis,
    /// The hooks that made this decision stricter (#1939): ids and `ask` or `deny` only.
    pub hooks: Option<Vec<ToolHookEntry>>,
    pub layer: Option<PermissionRuleLayer>,
    pub index: Option<i64>,
    pub file: Option<i64>,
    pub capped: Option<bool>,
    pub judge: Option<PermissionRuleRecordJudge>,
}

impl PermissionRuleRecord {
    pub fn new(basis: PermissionBasis) -> Self {
        PermissionRuleRecord {
            basis,
            hooks: None,
            layer: None,
            index: None,
            file: None,
            capped: None,
            judge: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionRuleRecordJudge {
    pub verdict: String,
    pub rule_id: Option<String>,
    pub reason_code: Option<String>,
    pub judge_config_ref: Option<String>,
    pub kind: Option<JudgedKind>,
    pub advisory: Option<bool>,
}
