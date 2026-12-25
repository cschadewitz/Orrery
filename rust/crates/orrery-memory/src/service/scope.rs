//! What a step's brief, search and marks may cover.

use orrery_core::memory::{MemorySessionPlace, repo_identity};
use orrery_model::OrreryConfigMemory;

/// A configuration's `memory` settings, as far as the brief reads them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryBriefConfig {
    pub repo: Option<String>,
    pub private_entries: Option<bool>,
    pub brief_tokens: Option<i64>,
    /// Whether steps may call `memory_search` (#1398).
    pub search: Option<bool>,
    /// Whether steps may call `memory_mark` and `memory_propose` (#1401).
    pub marks: Option<bool>,
}

impl From<&OrreryConfigMemory> for MemoryBriefConfig {
    fn from(memory: &OrreryConfigMemory) -> Self {
        MemoryBriefConfig {
            repo: memory.repo.clone(),
            private_entries: Some(memory.private_entries),
            brief_tokens: Some(memory.brief_tokens),
            search: Some(memory.search),
            marks: Some(memory.marks),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryBriefScope {
    pub place: MemorySessionPlace,
    pub allow_private: bool,
    pub budget_tokens: i64,
    pub search: bool,
    pub marks: bool,
}

/// What a step's brief may cover, from the run's `admitted` settings and the `live` ones: never
/// wider than either. A repo only when both name the same repository; private entries only when both
/// allow them; the smaller budget; `memory_search` (#1398), and marks and proposals (#1401), only
/// when both opt in. A run with no admitted settings gets no repo, no private entries and no search,
/// so a configuration changed after admission narrows a brief and never widens it.
pub fn brief_scope(
    workspace: &str,
    admitted: Option<&MemoryBriefConfig>,
    live: Option<&MemoryBriefConfig>,
    default_budget: i64,
) -> MemoryBriefScope {
    let repo = |config: Option<&MemoryBriefConfig>| repo_identity(config?.repo.as_deref());
    let both = |read: fn(&MemoryBriefConfig) -> Option<bool>| {
        admitted.and_then(read) == Some(true) && live.and_then(read) == Some(true)
    };
    let budget = |config: Option<&MemoryBriefConfig>| {
        let tokens = config.and_then(|config| config.brief_tokens);
        tokens.unwrap_or(default_budget)
    };
    MemoryBriefScope {
        place: MemorySessionPlace {
            workspace: workspace.to_owned(),
            repo: repo(admitted).filter(|name| Some(name) == repo(live).as_ref()),
        },
        allow_private: both(|config| config.private_entries),
        budget_tokens: budget(admitted).min(budget(live)),
        search: both(|config| config.search),
        marks: both(|config| config.marks),
    }
}
