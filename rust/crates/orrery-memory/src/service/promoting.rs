//! The promotion ladder's passes (#1404), and the pins they leave to a person.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{Result, finish};
use orrery_core::memory::{
    MemoryCounts, MemoryPinSuggestion, MemoryPromotionMove, MemoryPromotionMoveKind, MemoryPromotionPlan,
    MemoryPromotionSettings, PlanPromotionOptions, plan_promotion,
};
use orrery_model::{
    MEMORY_PROMOTION_POLICY, MemoryEntry, MemoryEvent, MemoryEventInput, MemoryEventMemoryLevelMoved,
    MemoryEventMemoryMarkedStale, MemoryEventPayload, MemoryLevel, MemoryOrigin, MemoryOriginKind, MemoryOwner,
    MemoryStatus, MutationActor,
};
use orrery_store::{MemoryAppendOptions, MemoryPinDecline, WriteGuard};

use super::reading::live;
use super::{Kept, MemoryService, entry_refusal, may_change_owner, told, watched};

/// What the promotion pass did (#1404): the moves the journal holds, the pins left to a person, and
/// whether it stopped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryPromotionResult {
    /// Moves the journal holds as made by this pass, each with its reason and counts.
    pub moved: Vec<MemoryPromotionMove>,
    /// Notes that qualify for the core but are a person's to pin.
    pub suggestions: Vec<MemoryPinSuggestion>,
    /// Moves attempted whose outcome could not be read back.
    pub uncertain: Vec<String>,
    /// Why it stopped before the end, when it did.
    pub stopped: Option<String>,
}

#[derive(Clone)]
pub struct MemoryPromoteOptions {
    /// The consolidation run that promotes.
    pub consolidation_run_id: String,
    /// Runs under the journal's lock before each write.
    pub guard: Option<WriteGuard>,
}

/// What a digest says when it cannot tell which notes to suggest pinning (#1404 part 2). One
/// stable sentence: the error behind it can name daemon-local paths, so it never leaves the daemon.
pub const MEMORY_SUGGESTIONS_UNKNOWN: &str = "the memory read counters could not be read";

/// A note offered to a person to pin (#1404 part 2), with why and the counts behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryPinSuggestionView {
    pub entry: Arc<MemoryEntry>,
    pub reason: String,
    pub counts: MemoryCounts,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryPinSuggestions {
    pub suggestions: Vec<MemoryPinSuggestionView>,
    /// Says, in a sentence safe to show anyone who reads the digest, that they could not be told.
    pub unknown: Option<&'static str>,
    /// Why, for the daemon's own diagnostics only: it can name daemon-local paths. Never sent.
    pub cause: Option<String>,
}

/// One of the promotion's two passes (#1404): whose view it reads, the notes it measures, and the
/// notes it may move. The shared notes alone first, then a person's own over the shared ones held
/// fixed, so a private note never decides a shared change.
#[derive(Clone, Copy)]
struct PromotionPass<'a> {
    /// The person whose own notes it moves; `None` for the shared pass.
    reader: Option<&'a str>,
}

impl PromotionPass<'_> {
    fn movable(self, entry: &MemoryEntry) -> bool {
        match (&entry.owner, self.reader) {
            (MemoryOwner::Shared(_), reader) => reader.is_none(),
            (MemoryOwner::User(_), reader) => reader.is_some() && told(&entry.owner, reader),
        }
    }
}

fn promotion_passes(person: &str) -> [PromotionPass<'_>; 2] {
    [PromotionPass { reader: None }, PromotionPass { reader: Some(person) }]
}

struct PlannedPass {
    plan: MemoryPromotionPlan,
    by_id: HashMap<String, Arc<MemoryEntry>>,
}

/// Why the moves stopped, and what could not be read back.
struct Stop {
    stopped: String,
    uncertain: Vec<String>,
}

impl MemoryService {
    /// The promotion ladder's pass for `person` (#1404), run by consolidation run
    /// `consolidation_run_id`: each move journaled under the policy's name with its reason and the
    /// counts behind it. In two passes, so each change stays within its note's audience: the shared
    /// notes alone, from what every reader is told and the shared journal's counters; then the
    /// person's own notes, measured over the shared ones held fixed. No private note or counter ever
    /// decides a change to a shared note, or appears in its reason.
    ///
    /// Counters that cannot be read are unknown, not zero: the pass then moves nothing and says why.
    /// Never fails for a stop partway: like admission, its result says what moved, and what could
    /// not be read back.
    pub async fn promote(
        &self,
        person: &str,
        settings: MemoryPromotionSettings,
        options: MemoryPromoteOptions,
    ) -> Result<MemoryPromotionResult> {
        self.open()?;
        let (this, person, now) = (self.clone(), person.to_owned(), self.iso_now());
        Ok(finish(async move {
            let mut result = MemoryPromotionResult::default();
            for pass in promotion_passes(&person) {
                // Read after the pass before it wrote: the shared core as it now stands.
                let planned = match this.plan_pass(pass, &settings, &now).await {
                    Ok(planned) => planned,
                    Err(error) => {
                        result.stopped = Some(error.message().to_owned());
                        break;
                    }
                };
                result.suggestions.extend(planned.plan.suggestions);
                let stop = this
                    .apply_moves(planned.plan.moves, &planned.by_id, &options, &mut result.moved)
                    .await;
                if let Some(stop) = stop {
                    result.stopped = Some(stop.stopped);
                    result.uncertain = stop.uncertain;
                    break;
                }
            }
            result
        })
        .await)
    }

    /// One of the promotion's passes, planned over the journal as it stands now.
    async fn plan_pass(
        &self,
        pass: PromotionPass<'_>,
        settings: &MemoryPromotionSettings,
        now: &str,
    ) -> Result<PlannedPass> {
        let mut entries = self.entries_for(pass.reader).await?;
        entries.retain(|entry| told(&entry.owner, pass.reader));
        let counters = self.counts_for(pass.reader).await?;
        let plan = plan_promotion(
            entries.iter().map(|entry| &**entry),
            &PlanPromotionOptions {
                now,
                settings,
                counts: &|id| counters.counts(id),
                core_budget_tokens: None,
                movable: Some(&|entry| pass.movable(entry)),
                declined: Some(&|id| counters.declined(id)),
            },
        );
        let by_id = entries.into_iter().map(|entry| (entry.id.clone(), entry)).collect();
        Ok(PlannedPass { plan, by_id })
    }

    /// The notes that qualify for the pinned core but are a person's to pin (#1404 part 2), as
    /// `actor`'s person would be offered them now under `settings`: the same two passes the
    /// promotion makes, planned and not applied. Only a person is offered any, since only a person
    /// pins. Counters that cannot be read are unknown: no suggestions.
    pub async fn pin_suggestions(
        &self,
        actor: &MutationActor,
        settings: &MemoryPromotionSettings,
    ) -> Result<MemoryPinSuggestions> {
        self.open()?;
        let Some(person) = self.person_of(Some(actor)) else {
            return Ok(MemoryPinSuggestions::default());
        };
        let now = self.iso_now();
        let mut suggestions = Vec::new();
        for pass in promotion_passes(&person) {
            match self.plan_pass(pass, settings, &now).await {
                Ok(PlannedPass { plan, by_id }) => {
                    suggestions.extend(plan.suggestions.into_iter().filter_map(|suggestion| {
                        Some(MemoryPinSuggestionView {
                            entry: by_id.get(&suggestion.entry_id)?.clone(),
                            reason: suggestion.reason,
                            counts: suggestion.counts,
                        })
                    }));
                }
                Err(error) => {
                    return Ok(MemoryPinSuggestions {
                        suggestions: Vec::new(),
                        unknown: Some(MEMORY_SUGGESTIONS_UNKNOWN),
                        cause: Some(error.message().to_owned()),
                    });
                }
            }
        }
        Ok(MemoryPinSuggestions {
            suggestions,
            ..MemoryPinSuggestions::default()
        })
    }

    /// A person declines a pin suggestion (#1404 part 2): it is not suggested or pinned by the policy
    /// again until later work confirms the note once more. Kept beside the note's journal with its
    /// read counter, never in the journal: it changes no entry. Only a person, over a note they may
    /// change.
    pub async fn decline_pin(&self, actor: &MutationActor, entry_id: &str) -> Result<()> {
        let person = self.require_person(actor)?;
        let (this, entry_id) = (self.clone(), entry_id.to_owned());
        finish(async move {
            let target = this.find(&entry_id, false).await?;
            may_change_owner(&person, &target.owner, &entry_id)?;
            let unpinned = |entry: &MemoryEntry| entry.status == MemoryStatus::Active && entry.level == MemoryLevel::L1;
            if !target.entry.as_ref().is_some_and(unpinned) {
                let message = format!("entry {entry_id} is not an unpinned active note");
                return Err(entry_refusal("not-suggested", message, &entry_id));
            }
            let counters = this.counts_for(Some(&person)).await?;
            let decline = MemoryPinDecline {
                at: this.iso_now(),
                confirmations: counters.counts(&entry_id).confirmations,
            };
            let live = live(&this.journal_state(target.kept).await?);
            match target.kept {
                Kept::Home => {
                    let home = this.open_home().await?;
                    home.usage().decline(home.id(), &entry_id, decline, &live).await?;
                }
                Kept::Workspace => {
                    this.journal()
                        .usage()
                        .decline(this.workspace(), &entry_id, decline, &live)
                        .await?;
                }
            }
            this.changed(vec![target.owner]);
            Ok(())
        })
        .await
    }

    /// Journal `moves` in order into `moved`; on a stop, why, and what could not be read back.
    async fn apply_moves(
        &self,
        moves: Vec<MemoryPromotionMove>,
        by_id: &HashMap<String, Arc<MemoryEntry>>,
        options: &MemoryPromoteOptions,
        moved: &mut Vec<MemoryPromotionMove>,
    ) -> Option<Stop> {
        for change in moves {
            let entry = by_id.get(&change.entry_id)?;
            let stopped = |stopped: String| {
                let uncertain = Vec::new();
                Some(Stop { stopped, uncertain })
            };
            let kept = match self.journal_for(entry).await {
                Ok(kept) => kept,
                Err(error) => return stopped(error.message().to_owned()),
            };
            let (guard, refused_by_guard): (_, Rc<Cell<bool>>) = watched(options.guard.clone());
            let input = MemoryEventInput {
                origin: MemoryOrigin {
                    policy: Some(MEMORY_PROMOTION_POLICY.to_owned()),
                    run_id: Some(options.consolidation_run_id.clone()),
                    ..MemoryOrigin::new(MemoryOriginKind::Policy)
                },
                payload: journaled(&change),
            };
            let append = MemoryAppendOptions {
                secrets: Vec::new(),
                guard,
            };
            let Err(error) = self.append(kept, input, append, vec![entry.owner.clone()]).await else {
                moved.push(change);
                continue;
            };
            let message = error.message().to_owned();
            if refused_by_guard.get() {
                return stopped(message);
            }
            // Refused or lost after the check: ask the journal whether this move is there.
            let Ok(events) = self.journal_events(kept).await else {
                return Some(Stop {
                    stopped: message,
                    uncertain: vec![change.entry_id],
                });
            };
            if events
                .iter()
                .any(|event| made(event, &change, &options.consolidation_run_id))
            {
                moved.push(change);
            }
            return stopped(message);
        }
        None
    }
}

/// The journal's event for `change`.
fn journaled(change: &MemoryPromotionMove) -> MemoryEventPayload {
    let entry_id = change.entry_id.clone();
    let moved = |entry_id, from, to, done| MemoryEventMemoryLevelMoved {
        entry_id,
        from,
        to,
        reason: format!("{done}: {}", change.reason),
    };
    match change.kind {
        MemoryPromotionMoveKind::Fade => MemoryEventMemoryMarkedStale {
            entry_id,
            reason: format!("faded: {}", change.reason),
        }
        .into(),
        MemoryPromotionMoveKind::Pin => moved(entry_id, MemoryLevel::L1, MemoryLevel::L3, "pinned").into(),
        MemoryPromotionMoveKind::Unpin => moved(entry_id, MemoryLevel::L3, MemoryLevel::L1, "unpinned").into(),
    }
}

/// Whether `event` is `change`, made by run `run_id`.
fn made(event: &MemoryEvent, change: &MemoryPromotionMove, run_id: &str) -> bool {
    let entry_id = match (&event.payload, change.kind) {
        (MemoryEventPayload::MemoryMarkedStale(stale), MemoryPromotionMoveKind::Fade) => &stale.entry_id,
        (
            MemoryEventPayload::MemoryLevelMoved(moved),
            MemoryPromotionMoveKind::Pin | MemoryPromotionMoveKind::Unpin,
        ) => &moved.entry_id,
        _ => return false,
    };
    *entry_id == change.entry_id
        && event.origin.kind == MemoryOriginKind::Policy
        && event.origin.run_id.as_deref() == Some(run_id)
}
