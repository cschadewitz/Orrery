//! What consolidation may do: the live `memory` configuration and the one a run was admitted under,
//! never wider than either.

use std::rc::Rc;

use orrery_core::memory::{
    MemoryAdmissionMethodName, MemoryPromotionSettings, MemorySessionPlace, memory_session_place,
};
use orrery_hooks::lifecycle::gates::LifecycleGateRunner;
use orrery_model::{MEMORY_BRIEF_BUDGET_TOKENS, MemoryKind, OrreryConfigMemory, OrreryConfigMemoryPromotion};

use crate::service::{MemoryBriefConfig, MemoryService, brief_scope};

/// The configuration a run was admitted under, as far as memory goes. A run outside any generation
/// has none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AdmittedMemory {
    pub memory: Option<OrreryConfigMemory>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemoryConsolidationSettings {
    pub workflow: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub evidence_chars: i64,
    /// The per-request spend cap in US dollars, all attempts together (the lower of both
    /// configurations'); absent: none. See `consolidation_spend` for how the spend is counted.
    pub max_budget_usd: Option<f64>,
    /// How learned notes become active (#1403): `auto` only while both configurations choose it.
    pub admission: MemoryAdmissionMethodName,
    /// The promotion ladder's rules (#1404), the narrower of both configurations' (`narrower_promotion`).
    pub promotion: MemoryPromotionSettings,
}

pub fn promotion_of(config: &OrreryConfigMemoryPromotion) -> MemoryPromotionSettings {
    let kinds = config.pin_kinds.iter();
    MemoryPromotionSettings {
        pin_kinds: kinds.filter_map(|kind| MemoryKind::parse(kind.as_str())).collect(),
        pin_confirmations: config.pin_confirmations,
        pin_reads: config.pin_reads,
        fade_days: config.fade_days as f64,
    }
}

/// The promotion rules both configurations allow: the kinds both name, the higher thresholds and
/// the longer fade. A configuration without them (an older admitted one) has the defaults.
pub fn narrower_promotion(
    live: Option<&MemoryPromotionSettings>,
    admitted: Option<&MemoryPromotionSettings>,
) -> MemoryPromotionSettings {
    let a = live.cloned().unwrap_or_default();
    let b = admitted.cloned().unwrap_or_default();
    MemoryPromotionSettings {
        pin_kinds: a
            .pin_kinds
            .into_iter()
            .filter(|kind| b.pin_kinds.contains(kind))
            .collect(),
        pin_confirmations: a.pin_confirmations.max(b.pin_confirmations),
        pin_reads: a.pin_reads.max(b.pin_reads),
        fade_days: a.fade_days.max(b.fade_days),
    }
}

/// What the nodes and the consolidator read: absent settings mean consolidation is off. Given the
/// run's admitted configuration, both answer for that and the live one together (never wider than
/// either); without it, for the live one alone (before a run is admitted).
#[derive(Clone)]
pub struct MemoryConsolidationSource {
    pub memory: MemoryService,
    pub place: Rc<dyn Fn(Option<&AdmittedMemory>) -> MemorySessionPlace>,
    pub settings: Rc<dyn Fn(Option<&AdmittedMemory>) -> Option<MemoryConsolidationSettings>>,
    /// The gates `memory.admitting` asks (#1941, experimental flag `hooks`): read at each admission, and
    /// asked only when one is registered there. Absent or answering `None`, admission is as before.
    pub admission_gates: Option<Rc<dyn Fn() -> Option<Rc<dyn LifecycleGateRunner>>>>,
}

/// Consolidation's settings from the live `memory` configuration and, for a run, the one it was
/// admitted under: off unless both opt in; private notes shown only when both allow them; the
/// smaller record bound. The workflow, agent and model are the live ones (they pick what starts).
pub fn consolidation_settings(
    live: Option<&OrreryConfigMemory>,
    admitted: Option<&AdmittedMemory>,
) -> Option<MemoryConsolidationSettings> {
    let live = live?;
    let now = &live.consolidate;
    // Paused learning (#1403) stops consolidation and admission, and leaves memory on.
    if !now.enabled || live.learning_paused {
        return None;
    }
    // Without an admitted configuration, the live one answers for both.
    let then = match admitted {
        Some(admitted) => admitted.memory.as_ref()?,
        None => live,
    };
    if !then.consolidate.enabled {
        return None;
    }
    // The lower of two spend caps, either absent: a cap either configuration sets holds.
    let caps = [now.max_budget_usd, then.consolidate.max_budget_usd];
    Some(MemoryConsolidationSettings {
        workflow: now.workflow.clone(),
        agent: now.agent.clone(),
        model: now.model.clone(),
        evidence_chars: now.evidence_chars.min(then.consolidate.evidence_chars),
        max_budget_usd: caps.into_iter().flatten().reduce(f64::min),
        // The narrower method: `ask` unless both choose the same other one.
        admission: if live.admission == then.admission {
            live.admission
        } else {
            MemoryAdmissionMethodName::Ask
        },
        promotion: narrower_promotion(
            Some(&promotion_of(&live.promotion)),
            Some(&promotion_of(&then.promotion)),
        ),
    })
}

/// Where consolidation reads and writes: the repo only while the admitted and live ones agree.
pub fn consolidation_place(
    workspace: &str,
    live: Option<&OrreryConfigMemory>,
    admitted: Option<&AdmittedMemory>,
) -> MemorySessionPlace {
    let Some(admitted) = admitted else {
        return memory_session_place(workspace, live.and_then(|live| live.repo.as_deref()));
    };
    let config = |memory: Option<&OrreryConfigMemory>| memory.map(MemoryBriefConfig::from);
    let (admitted, live) = (config(admitted.memory.as_ref()), config(live));
    brief_scope(workspace, admitted.as_ref(), live.as_ref(), MEMORY_BRIEF_BUDGET_TOKENS).place
}
