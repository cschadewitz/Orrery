//! What a caller may see and change of the corrections that runs take: what `startDaemon` of
//! packages/daemon/src/server.ts binds for `inputs.list`, `inputs.revise` and the methods beside it.
//!
//! With token authentication only. Every `await` here is a moment in which the caller's rights may
//! change, so the checks around it are repeated, in the order of the TypeScript.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::revision::input::{
    RevisionAccess, RevisionBoundary, RevisionGrants, RevisionInputServices, ScopedRevisions,
};
use orrery_auth::errors::auth_forbidden;
use orrery_auth::principal::PermissionSet;
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{MethodContext, Permission, Principal, ResourceScope, holds};
use orrery_base::{ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_control::revision_input::{PrincipalRevisionAccess, RevisionInputs};
use orrery_js::json::to_value;
use orrery_model::MutationActor;
use orrery_model::revision_input::{PendingRevisionTarget, PendingRevisionView, RevisionState};
use orrery_protocol::generated::inputs::{
    INPUTS_REVISION_ITEM_LIMIT, PendingRevisionsDiscoveryIncomplete, PendingRevisionsDiscoveryIncompleteReason,
    PendingRevisionsDiscoveryNotIncomplete,
};
use orrery_protocol::{
    OpenInputView, PENDING_REVISION_TARGET_SCHEMA, PendingRevisionSummary, PendingRevisionsDiscovery,
};
use orrery_reads::ReadModel;
use orrery_schema::Parse as _;

use crate::callers::{Bound, Callers};

/// Reads where a run waits for a correction, or still takes one.
pub type ReadBoundaries = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<Vec<RevisionBoundary>>>>;

/// The workspace's revisions, `DaemonOptions.revisionSources`.
#[derive(Clone)]
pub struct RevisionSources {
    pub services: Rc<RevisionInputServices>,
    pub read_boundaries: ReadBoundaries,
}

/// How many times a revision read observes a busy run before reporting it unsettled.
const OBSERVATION_ATTEMPTS: usize = 3;

/// The history moved while it was being observed: retryable, and never a refusal.
fn unsettled_observation(error: &OrreryError) -> bool {
    let reason = error.detail("reason").and_then(Json::as_str);
    error.is(ErrorCode::RunState) && matches!(reason, Some("observation-changed" | "revision-observation-uncertain"))
}

/// An active interpreter can own the fence, or keep appending past every attempt to observe it still.
fn busy(error: &OrreryError) -> bool {
    error.is(ErrorCode::RunLeased) || unsettled_observation(error)
}

/// The credential a call was made with, for as long as it is the same principal's.
#[derive(Clone)]
struct Caller {
    callers: Rc<Callers>,
    bound: Rc<Bound>,
}

impl Caller {
    fn of(callers: &Rc<Callers>, call: &MethodContext) -> Result<Caller> {
        Ok(Caller {
            bound: Rc::new(Bound::of(call)?),
            callers: callers.clone(),
        })
    }

    fn current(&self) -> Result<Principal> {
        let current = self.callers.current(&self.bound.credential_id)?;
        if current.id != self.bound.principal_id || current.credential_id.as_ref() != Some(&self.bound.credential_id) {
            return Err(auth_forbidden());
        }
        Ok(current)
    }

    /// The same, when it may still read runs.
    fn reader(&self) -> Result<Principal> {
        let current = self.current()?;
        if holds(&current, Permission::RunsRead) {
            Ok(current)
        } else {
            Err(auth_forbidden())
        }
    }

    async fn allows(&self, principal: &Principal, run_id: &str) -> Result<bool> {
        let runs = &self.callers.authorizer.runs;
        runs.allows(principal, run_id, RunAccessKind::Act).await
    }

    async fn may_read(&self, run_id: &str) -> Result<bool> {
        self.allows(&self.reader()?, run_id).await
    }
}

/// `ctx.inputRevisionRestrictions`: which runs a caller could see when its list was begun.
pub struct InputRestrictions {
    caller: Caller,
    original: (PermissionSet, ResourceScope),
    visibility: IndexMap<String, bool>,
}

impl InputRestrictions {
    /// Over the runs of `inputs`, and those whose pending revisions are asked for.
    pub async fn begin(
        callers: &Rc<Callers>,
        call: &MethodContext,
        inputs: &[OpenInputView],
        revision_run_ids: &[String],
    ) -> Result<InputRestrictions> {
        let caller = Caller::of(callers, call)?;
        let original = authority(&caller)?;
        let mut visibility = IndexMap::new();
        for run_id in inputs.iter().map(|input| &input.run_id).chain(revision_run_ids) {
            if !visibility.contains_key(run_id) {
                let visible = caller.may_read(run_id).await?;
                visibility.insert(run_id.clone(), visible);
            }
        }
        Ok(InputRestrictions {
            caller,
            original,
            visibility,
        })
    }

    /// The inputs the caller may see, each with the action that only a revision may take and its marker
    /// as a phone gate.
    pub async fn project(&self, reads: &ReadModel, inputs: Vec<OpenInputView>) -> Result<Vec<OpenInputView>> {
        let mut projected = Vec::new();
        for mut input in inputs {
            // Filter before any private pin lookup. An authorization change during this or a
            // later boundary/discovery read refuses the complete result, including metadata.
            if self.visibility.get(&input.run_id) != Some(&true) {
                continue;
            }
            self.check_authority()?;
            if !self.caller.may_read(&input.run_id).await? {
                return Err(auth_forbidden());
            }
            // A phone gate's marker (#476, 2.172) comes from the same pinned lookup, never a second.
            let declared = reads.input_declaration(&input).await?;
            input.revision_action_id = declared.revision_action_id;
            input.phone_gate = declared.phone_gate;
            projected.push(input);
        }
        self.recheck().await?;
        Ok(projected)
    }

    /// Whether everything the list was made from still holds.
    pub async fn recheck(&self) -> Result<()> {
        self.check_authority()?;
        for (run_id, allowed) in &self.visibility {
            if self.caller.may_read(run_id).await? != *allowed {
                return Err(auth_forbidden());
            }
        }
        self.check_authority()
    }

    fn check_authority(&self) -> Result<()> {
        if authority(&self.caller)? == self.original {
            Ok(())
        } else {
            Err(auth_forbidden())
        }
    }
}

fn authority(caller: &Caller) -> Result<(PermissionSet, ResourceScope)> {
    let current = caller.reader()?;
    Ok((current.permissions, current.scope))
}

/// The revisions of a daemon that takes them: one with token authentication, an identity and control.
#[derive(Clone)]
pub struct CallerRevisions {
    pub callers: Rc<Callers>,
    pub workspace_id: String,
    pub sources: RevisionSources,
}

impl CallerRevisions {
    fn access_for(&self, caller: &Caller) -> Rc<dyn RevisionAccess> {
        let bound = caller.clone();
        Rc::new(PrincipalRevisionAccess {
            workspace_id: self.workspace_id.clone(),
            principal_id: caller.bound.principal_id.clone(),
            current_principal: Rc::new(move || {
                let current = bound.current();
                Box::pin(async move { current })
            }),
            authorizer: self.callers.authorizer.clone(),
        })
    }

    /// `ctx.revisionInputs`: the service as this caller may use it.
    pub fn inputs(&self, call: &MethodContext) -> Result<RevisionInputs> {
        let access = self.access_for(&Caller::of(&self.callers, call)?);
        Ok(RevisionInputs {
            service: self.sources.services.for_access(access.clone()),
            access,
        })
    }

    /// A revision read observes a run's whole history and checks it is unchanged after. A run
    /// that is busy appending (a running agent step) moves under it, which is a fact about
    /// timing, not a failure (#1213): observe it again a few times before giving up.
    async fn settled_boundaries(&self, run_id: &str) -> Result<Vec<RevisionBoundary>> {
        let mut attempt = 1;
        loop {
            match (self.sources.read_boundaries)(run_id.to_owned()).await {
                Err(error) if attempt < OBSERVATION_ATTEMPTS && unsettled_observation(&error) => attempt += 1,
                observed => return observed,
            }
        }
    }

    /// `ctx.revisionBoundaries`: where the run takes a correction, for a caller that may give one.
    pub async fn boundaries(&self, call: &MethodContext, run_id: &str) -> Result<Vec<RevisionBoundary>> {
        let caller = Caller::of(&self.callers, call)?;
        let visible = async || {
            let current = caller.current()?;
            let needed = [Permission::RunsRead, Permission::InputsAnswer, Permission::RunsControl];
            let granted = needed.into_iter().all(|permission| holds(&current, permission));
            Ok::<_, OrreryError>(granted && caller.allows(&current, run_id).await?)
        };
        // `inputs.list` still filters inaccessible rows normally. Optional enrichment must not
        // turn an unowned row into an error (or read its protected boundary first).
        if !visible().await? {
            return Ok(Vec::new());
        }
        let boundaries = match self.settled_boundaries(run_id).await {
            // Absence of this optional projection makes no claim about revision acceptance;
            // unexpected store/auth failures surface.
            Err(error) if busy(&error) => return Ok(Vec::new()),
            observed => observed?,
        };
        Ok(if visible().await? { boundaries } else { Vec::new() })
    }

    /// `ctx.pendingRevisionDiscovery`: the corrections that `run_ids` hold now, without their text.
    pub async fn pending(&self, call: &MethodContext, run_ids: &[String]) -> Result<PendingRevisionsDiscovery> {
        let caller = Caller::of(&self.callers, call)?;
        caller.reader()?;
        if run_ids.is_empty() {
            let reason = PendingRevisionsDiscoveryIncompleteReason::RunScopeRequired;
            return Ok(discovered(Vec::new(), Some(reason)));
        }
        let metadata = MetadataOnly(self.access_for(&caller));
        let mut discovery = Discovery {
            revisions: self,
            service: self.sources.services.for_access(Rc::new(metadata)),
            caller,
            items: Vec::new(),
            omissions: IndexMap::new(),
            inspected: 0,
        };
        for run_id in run_ids {
            discovery.inspect(run_id).await?;
        }
        discovery.finish().await
    }
}

fn discovered(
    items: Vec<PendingRevisionSummary>,
    reason: Option<PendingRevisionsDiscoveryIncompleteReason>,
) -> PendingRevisionsDiscovery {
    match reason {
        Some(reason) => PendingRevisionsDiscoveryIncomplete { items, reason }.into(),
        None => PendingRevisionsDiscoveryNotIncomplete { items }.into(),
    }
}

/// Reading summaries cannot materialize text, even for a caller that may separately fetch it.
/// Retry/service authority remains pinned to the original invocation.
struct MetadataOnly(Rc<dyn RevisionAccess>);

#[async_trait(?Send)]
impl RevisionAccess for MetadataOnly {
    fn principal_id(&self) -> &str {
        self.0.principal_id()
    }

    fn workspace_id(&self) -> &str {
        self.0.workspace_id()
    }

    async fn actor(&self) -> Result<MutationActor> {
        self.0.actor().await
    }

    async fn read(&self, run_id: &str) -> Result<RevisionGrants> {
        self.0.read(run_id).await?;
        Ok(RevisionGrants {
            content: false,
            mutate: false,
        })
    }

    async fn mutate(&self, run_id: &str) -> Result<()> {
        self.0.mutate(run_id).await
    }
}

/// One look at the pending revisions of some runs.
struct Discovery<'a> {
    revisions: &'a CallerRevisions,
    service: ScopedRevisions,
    caller: Caller,
    items: Vec<PendingRevisionSummary>,
    /// Why part of a run's revisions is missing.
    omissions: IndexMap<String, PendingRevisionsDiscoveryIncompleteReason>,
    inspected: i64,
}

impl Discovery<'_> {
    fn omit(&mut self, run_id: &str, reason: PendingRevisionsDiscoveryIncompleteReason) {
        let limit = PendingRevisionsDiscoveryIncompleteReason::Limit;
        if reason == limit || !self.omissions.contains_key(run_id) {
            self.omissions.insert(run_id.to_owned(), reason);
        }
    }

    fn omit_unavailable(&mut self, run_id: &str) {
        self.omit(run_id, PendingRevisionsDiscoveryIncompleteReason::BoundaryUnavailable);
    }

    async fn inspect(&mut self, run_id: &str) -> Result<()> {
        // An inaccessible run contributes neither candidates, counts nor omission reasons.
        if !self.caller.may_read(run_id).await? {
            return Ok(());
        }
        let boundaries = match self.revisions.settled_boundaries(run_id).await {
            // A run still being written is not a failed refresh (#1213): it is reported as an
            // omission, so the client says part of the list is unavailable instead of failing.
            Err(error) if busy(&error) => {
                if self.caller.may_read(run_id).await? {
                    self.omit_unavailable(run_id);
                }
                return Ok(());
            }
            observed => observed?,
        };
        if !self.caller.may_read(run_id).await? {
            return Ok(());
        }
        for matching in self.candidates(run_id, boundaries) {
            let [target] = &matching[..] else {
                self.omit_unavailable(run_id);
                continue;
            };
            if self.inspected >= INPUTS_REVISION_ITEM_LIMIT {
                self.omit(run_id, PendingRevisionsDiscoveryIncompleteReason::Limit);
                break;
            }
            if !self.caller.may_read(run_id).await? {
                break;
            }
            self.inspected += 1;
            let pending = match self.service.read_pending(target).await {
                // Losing the fence or a concurrently superseded destination is incomplete
                // discovery, never an invented empty/accepted history. Journal/auth faults
                // are deliberately not folded into successful omission.
                Err(error) if error.is(ErrorCode::RunLeased) || error.is(ErrorCode::RevisionStale) => {
                    if self.caller.may_read(run_id).await? {
                        self.omit_unavailable(run_id);
                    }
                    continue;
                }
                Err(error) => {
                    if error.is(ErrorCode::RunNotFound) && !self.caller.may_read(run_id).await? {
                        break;
                    }
                    return Err(error);
                }
                Ok(pending) => pending,
            };
            if !self.caller.may_read(run_id).await? {
                break;
            }
            match summary(&pending) {
                Some(summary) => self.items.push(summary),
                None => self.omit_unavailable(run_id),
            }
        }
        Ok(())
    }

    /// The current revision of each of the run's destinations. More than one is ambiguous.
    fn candidates(&mut self, run_id: &str, boundaries: Vec<RevisionBoundary>) -> Vec<Vec<PendingRevisionTarget>> {
        let mut candidates: IndexMap<String, Vec<PendingRevisionTarget>> = IndexMap::new();
        for boundary in boundaries {
            let Some(revision_id) = boundary.current_revision_id else {
                continue;
            };
            let target = to_value(&PendingRevisionTarget {
                run_id: boundary.target.run_id,
                revision_id,
                destination_id: boundary.target.destination_id,
                attempt_id: boundary.attempt_id,
            });
            let target = PENDING_REVISION_TARGET_SCHEMA.read::<PendingRevisionTarget>(&target);
            let Some(target) = target.ok().filter(|target| target.run_id == run_id) else {
                self.omit_unavailable(run_id);
                continue;
            };
            let known = candidates.contains_key(&target.destination_id);
            if !known && candidates.len() as i64 > INPUTS_REVISION_ITEM_LIMIT {
                self.omit(run_id, PendingRevisionsDiscoveryIncompleteReason::Limit);
                continue;
            }
            let matching = candidates.entry(target.destination_id.clone()).or_default();
            if matching.len() < 2 {
                matching.push(target);
            }
        }
        candidates.into_values().collect()
    }

    async fn finish(self) -> Result<PendingRevisionsDiscovery> {
        let mut authorized = Vec::new();
        for item in self.items {
            if self.caller.may_read(&item.target.run_id).await? {
                authorized.push(item);
            }
        }
        let limit = PendingRevisionsDiscoveryIncompleteReason::Limit;
        let mut reason = None;
        for (run_id, omission) in self.omissions {
            if self.caller.may_read(&run_id).await? && (reason.is_none() || omission == limit) {
                reason = Some(omission);
            }
        }
        self.caller.reader()?;
        Ok(discovered(authorized, reason))
    }
}

/// What a list may say of a pending revision, or `None` when it cannot be shown.
fn summary(pending: &PendingRevisionView) -> Option<PendingRevisionSummary> {
    if pending.state == RevisionState::Superseded {
        return None;
    }
    let mut summary = json!({
        "target": pending.target,
        "expectedRevision": pending.expected_revision,
        "state": pending.state,
    });
    if let Some(reason) = pending.unavailable_reason {
        summary["unavailableReason"] = to_value(&reason);
    }
    PendingRevisionSummary::parse(&summary).ok()
}
