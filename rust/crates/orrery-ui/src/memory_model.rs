//! Project memory's daemon methods (#1397, protocol 2.15; experimental flag `project-memory`, ADR 0012).
//!
//! A thin layer over the engine's one memory writer (`MemoryService`): every call names the
//! verified actor the guard bound to it (`MethodContext::mutation_actor`), and the service decides
//! from that actor's exact credential who it is (memory_people.rs). Nothing here takes an owner,
//! a person or a principal from the params. A place is named by kind; this layer fills in the
//! workspace identity and the repository the workspace's configuration names, never a caller's
//! string. Constructed only when the service is, so with the flag off the methods are not in the
//! table at all and answer as unknown methods do.

use std::rc::Rc;
use std::sync::Arc;

use orrery_auth::changes::ChangeFeed;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::memory::promotion::MemoryPromotionSettings;
use orrery_core::memory::{MemoryMove, MemoryMoveKind};
use orrery_memory::MemoryService;
use orrery_memory::service::{
    MemoryDigestPeriod, MemoryForgotten, MemoryLevelOptions, MemoryPinSuggestions, MemoryWrite, MemoryWriteOwner,
};
use orrery_model::{
    MemoryEntry, MemoryOwner, MemoryPlace, MemoryPlaceEverywhere, MemoryPlaceProject, MemoryPlaceRepo, MutationActor,
};
use orrery_protocol::subscriptions::NotificationMethod;
use orrery_protocol::{
    MEMORY_HISTORY_MAX, MemoryAcceptParams, MemoryAddParams, MemoryAddParamsOwner, MemoryDeclinePinParams,
    MemoryDeclinePinResult, MemoryDigestParams, MemoryDigestResult, MemoryDigestResultAdmitted, MemoryDigestResultHeld,
    MemoryDigestResultSuggestions, MemoryEntryResult, MemoryForgetParams, MemoryForgetResult, MemoryGetParams,
    MemoryHistoryParams, MemoryHistoryResult, MemoryLevelParams, MemoryListParams, MemoryListResult, MemoryMoveView,
    MemoryPlaceKindParam, MemoryRejectParams, MemorySupersedeParams, MemoryUndoParams,
};
use orrery_store::MemoryAppendOptions;

pub struct MemoryModelOptions {
    pub service: MemoryService,
    /// The workspace identity: every `project` place here.
    pub workspace: String,
    /// The repository identity the workspace's configuration names now, if any.
    pub repo: Rc<dyn Fn() -> Option<String>>,
    /// Values a write is redacted with before it is stored: the active configuration's secrets.
    /// A person's own words carry no run, so these are the only secrets the daemon knows of.
    pub secrets: Option<Rc<dyn Fn() -> Vec<Json>>>,
    /// The promotion rules the live configuration sets (`memory.promotion`), for the pin suggestions
    /// a digest lists (#1404 part 2). `None`: a digest lists none.
    pub promotion: Option<Rc<dyn Fn() -> MemoryPromotionSettings>>,
    pub now: Option<Rc<dyn Fn() -> String>>,
}

impl MemoryModelOptions {
    /// With what has no default.
    pub fn new(service: MemoryService, workspace: impl Into<String>, repo: Rc<dyn Fn() -> Option<String>>) -> Self {
        MemoryModelOptions {
            service,
            workspace: workspace.into(),
            repo,
            secrets: None,
            promotion: None,
            now: None,
        }
    }
}

#[derive(Clone)]
pub struct MemoryModel(Rc<MemoryModelOptions>);

/// No bound actor is no call: the guard always binds one, so this is an embedder's mistake.
fn required(actor: Option<&MutationActor>) -> Result<&MutationActor> {
    actor.ok_or_else(|| OrreryError::new(ErrorCode::NotSupported, "project memory needs an authenticated caller"))
}

pub fn memory_model(options: MemoryModelOptions) -> MemoryModel {
    MemoryModel(Rc::new(options))
}

impl MemoryModel {
    fn now(&self) -> String {
        match &self.0.now {
            Some(now) => now(),
            None => orrery_js::date::now_iso(),
        }
    }

    fn append(&self) -> MemoryAppendOptions {
        MemoryAppendOptions {
            secrets: self.0.secrets.as_ref().map(|secrets| secrets()).unwrap_or_default(),
            guard: None,
        }
    }

    fn place(&self, kind: Option<MemoryPlaceKindParam>) -> Result<MemoryPlace> {
        match kind.unwrap_or(MemoryPlaceKindParam::Project) {
            MemoryPlaceKindParam::Everywhere => Ok(MemoryPlace::Everywhere(MemoryPlaceEverywhere {})),
            MemoryPlaceKindParam::Project => Ok(MemoryPlace::Project(MemoryPlaceProject {
                workspace: self.0.workspace.clone(),
            })),
            MemoryPlaceKindParam::Repo => {
                let repo = (self.0.repo)().ok_or_else(|| {
                    OrreryError::new(
                        ErrorCode::MemoryInvalid,
                        "this workspace names no repository: set memory.repo in its configuration to place an entry in it",
                    )
                    .with_details(json!({ "reason": "no-repo" }))
                })?;
                Ok(MemoryPlace::Repo(MemoryPlaceRepo { repo }))
            }
        }
    }

    fn write(&self, params: MemoryAddParams) -> Result<MemoryWrite> {
        Ok(MemoryWrite {
            kind: params.kind,
            text: params.text,
            why: params.why,
            topic: params.topic,
            owner: match params.owner {
                Some(MemoryAddParamsOwner::User) => MemoryWriteOwner::User,
                Some(MemoryAddParamsOwner::Shared) | None => MemoryWriteOwner::Shared,
            },
            place: self.place(params.place)?,
            visibility: params.visibility,
        })
    }

    fn result(&self, entry: MemoryEntry) -> MemoryEntryResult {
        MemoryEntryResult {
            entry,
            as_of: self.now(),
        }
    }

    fn level(&self, reason: Option<String>) -> MemoryLevelOptions {
        MemoryLevelOptions {
            reason: reason.filter(|reason| !reason.is_empty()),
            append: self.append(),
        }
    }

    pub async fn list(&self, params: MemoryListParams, actor: Option<&MutationActor>) -> Result<MemoryListResult> {
        let entries = self.0.service.list(required(actor)?).await?;
        let status = params.status;
        let asked = |entry: &Arc<MemoryEntry>| status.as_ref().is_none_or(|status| status.contains(&entry.status));
        Ok(MemoryListResult {
            entries: entries.into_iter().filter(asked).map(Arc::unwrap_or_clone).collect(),
            as_of: self.now(),
        })
    }

    pub async fn get(&self, params: MemoryGetParams, actor: Option<&MutationActor>) -> Result<MemoryEntryResult> {
        let entry = self.0.service.get(required(actor)?, &params.id).await?;
        Ok(self.result(Arc::unwrap_or_clone(entry)))
    }

    pub async fn add(&self, params: MemoryAddParams, actor: Option<&MutationActor>) -> Result<MemoryEntryResult> {
        let who = required(actor)?;
        let write = self.write(params)?;
        Ok(self.result(self.0.service.add(who, write, self.append()).await?))
    }

    pub async fn supersede(
        &self,
        params: MemorySupersedeParams,
        actor: Option<&MutationActor>,
    ) -> Result<MemoryEntryResult> {
        let MemorySupersedeParams {
            id,
            kind,
            text,
            why,
            topic,
            owner,
            place,
            visibility,
        } = params;
        let who = required(actor)?;
        let write = self.write(MemoryAddParams {
            kind,
            text,
            why,
            topic,
            owner,
            place,
            visibility,
        })?;
        Ok(self.result(self.0.service.supersede(who, &id, write, self.append()).await?))
    }

    pub async fn pin(&self, params: MemoryLevelParams, actor: Option<&MutationActor>) -> Result<MemoryEntryResult> {
        let who = required(actor)?;
        self.0.service.pin(who, &params.id, self.level(params.reason)).await?;
        Ok(self.result(Arc::unwrap_or_clone(self.0.service.get(who, &params.id).await?)))
    }

    pub async fn unpin(&self, params: MemoryLevelParams, actor: Option<&MutationActor>) -> Result<MemoryEntryResult> {
        let who = required(actor)?;
        self.0.service.unpin(who, &params.id, self.level(params.reason)).await?;
        Ok(self.result(Arc::unwrap_or_clone(self.0.service.get(who, &params.id).await?)))
    }

    pub async fn forget(
        &self,
        params: MemoryForgetParams,
        actor: Option<&MutationActor>,
    ) -> Result<MemoryForgetResult> {
        let who = required(actor)?;
        // Read before the forget: afterwards the entry's content, copies included, is gone.
        let before = self.0.service.get(who, &params.id).await.ok();
        let forgotten = self.0.service.forget(who, &params.id).await?;
        Ok(self.gone(forgotten, before.as_deref()))
    }

    /// The moves one entry has made (#1407, protocol 2.190).
    pub async fn history(
        &self,
        params: MemoryHistoryParams,
        actor: Option<&MutationActor>,
    ) -> Result<MemoryHistoryResult> {
        let mut moves = self.0.service.history(required(actor)?, &params.id).await?;
        let most = usize::try_from(MEMORY_HISTORY_MAX).unwrap_or(usize::MAX);
        let earlier = moves.len().saturating_sub(most);
        moves.drain(..earlier);
        Ok(MemoryHistoryResult {
            id: params.id,
            moves: moves.into_iter().map(move_view).collect(),
            earlier: i64::try_from(earlier).unwrap_or(i64::MAX),
            as_of: self.now(),
        })
    }

    /// What admission made active in a period, and what waits for a person (#1403).
    pub async fn digest(
        &self,
        params: MemoryDigestParams,
        actor: Option<&MutationActor>,
    ) -> Result<MemoryDigestResult> {
        let who = required(actor)?;
        let period = MemoryDigestPeriod {
            since: params.since,
            until: params.until,
        };
        let digest = self.0.service.digest(who, period).await?;
        let offered = match &self.0.promotion {
            Some(promotion) => Some(self.0.service.pin_suggestions(who, &promotion()).await?),
            None => None,
        };
        // The stable sentence only: `cause` can name daemon-local paths.
        let (suggestions, suggestions_unknown) = match offered {
            Some(MemoryPinSuggestions {
                suggestions, unknown, ..
            }) => (
                Some(
                    (suggestions.into_iter())
                        .map(|offered| MemoryDigestResultSuggestions {
                            entry: Arc::unwrap_or_clone(offered.entry),
                            reason: offered.reason,
                            reads: offered.counts.reads,
                            confirmations: offered.counts.confirmations,
                        })
                        .collect(),
                ),
                unknown.map(str::to_owned),
            ),
            None => (None, None),
        };
        // Hooks (#1941): the proposals a gate held, by gate id and fixed codes only; absent when none.
        let held: Vec<_> = (digest.held.into_iter())
            .map(|note| MemoryDigestResultHeld {
                entry_id: note.entry_id,
                at: note.hold.at.clone(),
                gate: note.hold.gate.clone(),
                failed: note.hold.failed,
                failure: note.hold.failure.clone(),
            })
            .collect();
        Ok(MemoryDigestResult {
            since: digest.since,
            until: digest.until,
            admitted: (digest.admitted.into_iter())
                .map(|admitted| MemoryDigestResultAdmitted {
                    entry_id: admitted.entry_id,
                    at: admitted.at,
                    entry: admitted.entry.map(Arc::unwrap_or_clone),
                    undoable: admitted.undoable,
                })
                .collect(),
            waiting: digest.waiting.into_iter().map(Arc::unwrap_or_clone).collect(),
            suggestions,
            suggestions_unknown,
            held: (!held.is_empty()).then_some(held),
            as_of: self.now(),
        })
    }

    /// A person says no to a pin suggestion (#1404 part 2).
    pub async fn decline_pin(
        &self,
        params: MemoryDeclinePinParams,
        actor: Option<&MutationActor>,
    ) -> Result<MemoryDeclinePinResult> {
        self.0.service.decline_pin(required(actor)?, &params.id).await?;
        Ok(MemoryDeclinePinResult { as_of: self.now() })
    }

    pub async fn accept(&self, params: MemoryAcceptParams, actor: Option<&MutationActor>) -> Result<MemoryEntryResult> {
        let who = required(actor)?;
        let accepted = (self.0.service)
            .accept(who, &params.id, params.text, self.append())
            .await?;
        Ok(self.result(accepted))
    }

    pub async fn reject(
        &self,
        params: MemoryRejectParams,
        actor: Option<&MutationActor>,
    ) -> Result<MemoryForgetResult> {
        let who = required(actor)?;
        let before = self.0.service.get(who, &params.id).await.ok();
        let forgotten = self.0.service.reject(who, &params.id).await?;
        Ok(self.gone(forgotten, before.as_deref()))
    }

    pub async fn undo(&self, params: MemoryUndoParams, actor: Option<&MutationActor>) -> Result<MemoryForgetResult> {
        let who = required(actor)?;
        let before = self.0.service.get(who, &params.id).await.ok();
        let forgotten = self.0.service.undo(who, &params.id).await?;
        Ok(self.gone(forgotten, before.as_deref()))
    }

    /// The service's change seam for one subscriber, for `memory.changed`: only the changes that
    /// can alter what `viewer` (read as each change lands) sees through `memory.list`. A change to
    /// another person's own entry is not told to them at all, not even that it happened.
    pub fn changes_for(&self, viewer: Rc<dyn Fn() -> Option<MutationActor>>) -> ChangeFeed {
        let service = self.0.service.clone();
        Rc::new(move |announce| {
            let (seen_by, viewer) = (service.clone(), viewer.clone());
            service.on_change(move |change| {
                let Some(actor) = viewer() else { return };
                // Only the time leaves: the owners stay here.
                if seen_by.sees(Some(&actor), change) {
                    announce(NotificationMethod::MemoryChanged, json!({ "at": change.at }));
                }
            })
        })
    }

    fn gone(&self, result: MemoryForgotten, before: Option<&MemoryEntry>) -> MemoryForgetResult {
        MemoryForgetResult {
            forgotten: result.forgotten,
            purged: i64::try_from(result.purged).unwrap_or(i64::MAX),
            remains: remains_of(before),
            as_of: self.now(),
        }
    }
}

fn move_view(MemoryMove { at, origin, kind }: MemoryMove) -> MemoryMoveView {
    let view = |kind: &str| MemoryMoveView::new(at, origin, kind.to_owned());
    match kind {
        MemoryMoveKind::Written {
            status,
            level,
            replaced,
        } => MemoryMoveView {
            status: Some(status),
            level: Some(level),
            replaced: Some(replaced),
            ..view("written")
        },
        MemoryMoveKind::Held { gate, failed, failure } => MemoryMoveView {
            gate: Some(gate),
            failed: Some(failed),
            failure,
            ..view("held")
        },
        MemoryMoveKind::Activated { replaced } => MemoryMoveView {
            replaced: Some(replaced),
            ..view("activated")
        },
        MemoryMoveKind::Confirmed => view("confirmed"),
        MemoryMoveKind::Stale { reason } => MemoryMoveView {
            reason: Some(reason),
            ..view("stale")
        },
        MemoryMoveKind::Level { from, to, reason } => MemoryMoveView {
            from: Some(from),
            to: Some(to),
            reason: Some(reason),
            ..view("level")
        },
        MemoryMoveKind::Superseded { by } => MemoryMoveView {
            by: Some(by),
            ..view("superseded")
        },
        MemoryMoveKind::Replaced { replaced } => MemoryMoveView {
            replaced: Some(replaced),
            ..view("replaced")
        },
    }
}

/// Where a forgotten entry may still be, which Orrery cannot reach. Plain sentences for a person.
fn remains_of(entry: Option<&MemoryEntry>) -> Vec<String> {
    let mut remains = vec![
        "Agent sessions that were given it in a brief keep their own transcripts; Orrery's run records name only its id."
            .to_owned(),
    ];
    if let Some(entry) = entry.filter(|entry| !entry.copies.is_empty()) {
        remains.push(format!(
            "Its linked copies are separate entries and are not forgotten: {}.",
            entry.copies.join(", ")
        ));
    }
    let at_home = entry.is_some_and(|entry| {
        matches!(entry.owner, MemoryOwner::User(_)) && matches!(entry.place, MemoryPlace::Everywhere(_))
    });
    remains.push(
        if at_home {
            "Backups of your user-memory home made before now still hold it until they are deleted."
        } else {
            "Backups or copies of this workspace's store made before now still hold it."
        }
        .to_owned(),
    );
    remains
}
