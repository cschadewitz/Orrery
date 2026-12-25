//! The daemon's view service (#1967, protocol 2.141; incubating flag `agent-ui`, ADR 0016): who an
//! agent-designed view belongs to, which revision its owner sees, and who may change what.
//!
//! It is the one writer of the view journal (`<store>/ui-views/`, #1966). What it holds, whatever
//! calls it:
//!
//! - **Ownership comes from the credential.** Every call names the actor the guard bound to it
//!   (`MethodContext::mutation_actor`); no params name an owner. A view that is another principal's
//!   answers exactly as one that does not exist, on every method, with the same error.
//! - **A spec is validated before it is written and again when it is read.** `validate_ui_spec` is
//!   the only thing that decides what a spec is; core carries it as opaque sealed JSON.
//! - **A save never changes what the person sees.** It appends a revision; only the person's own
//!   `activate` moves the current revision, and only their own call keeps, pins, renames or
//!   deletes.
//! - **Who wrote what comes from the verified call** (`UiCaller`, caller.rs; ADR 0016,
//!   "Authority"). A save is recorded as the person's only when the call carries owner authority
//!   (the credential holds `ui.manage`, on the person's own client) and as an agent's otherwise,
//!   with the credential it came through. No params say either. The guard refuses a proposer
//!   every method but the reads and `save`; this service refuses again, so a lifecycle change is
//!   never written for a caller without owner authority.
//! - **A view's thread comes from the verified call too** (#1973, protocol 2.144). An agent's
//!   revision carries the route the daemon verified, and the coordinator thread only when the
//!   daemon's own gateway made the call for that thread's session. `threadId` on a summary and
//!   the `ui.views.list` filter read that and nothing a request said.
//! - **Bounded.** 100 views and 20 drafts an owner, 50 revisions a view (the journal drops the
//!   oldest that is neither current nor latest), and a draft nobody kept is removed 14 days after
//!   it last changed.
//! - **A comment is the person's own** (#1972, protocol 2.143). It is anchored to a revision the
//!   view holds and optionally to a node of that revision's spec, and only its owner resolves it:
//!   writing and resolving one need owner authority, as a lifecycle change does. A proposer reads
//!   the comments, and a revision it saves may say which open ones it addresses; that marks them
//!   and resolves nothing.
//!
//! Constructed only while the flag is on, and constructing it touches nothing on disk: the
//! journal's directory appears with the first save.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::changes::ChangeFeed;
use orrery_auth::errors::auth_forbidden;
use orrery_base::{
    Clock, ErrorCode, Json, Listeners, Logger, OrreryError, Promise, Resolver, Result, Subscription, Timeout, finish,
    json, system_clock,
};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::ui_view::{
    SealedUiSpec, UiViewRefusal, UiViewState, open_ui_view_feedback, seal_ui_spec, ui_view_refusal, ui_view_revision,
};
use orrery_js::json::{parse, to_value};
use orrery_js::{date, string};
use orrery_model::{
    MutationActor, UI_VIEW_LIMITS, UiView, UiViewAuthor, UiViewAuthorAgent, UiViewAuthorAgentVia, UiViewAuthorPerson,
    UiViewAuthorSystem, UiViewEvent, UiViewEventInput, UiViewEventPayload, UiViewEventViewActivated,
    UiViewEventViewCreated, UiViewEventViewDeleted, UiViewEventViewDeletedReason, UiViewEventViewFeedbackAdded,
    UiViewEventViewFeedbackResolved, UiViewEventViewPinned, UiViewEventViewRenamed, UiViewEventViewRevised,
    UiViewEventViewUnpinned, UiViewRevision, UiViewStatus,
};
use orrery_protocol::subscriptions::NotificationMethod;
use orrery_protocol::{
    NewerMinor, UI_VIEW_QUOTAS, UiBinding, UiFeedbackAddParams, UiFeedbackListParams, UiFeedbackListResult,
    UiFeedbackResolveParams, UiFeedbackResult, UiReadSpec, UiSpecIssue, UiViewResult, UiViewRevisionInfo,
    UiViewSummary, UiViewSummaryLatest, UiViewsActivateParams, UiViewsDeleteParams, UiViewsDeleteResult,
    UiViewsDeleteResultRemains, UiViewsGetParams, UiViewsGetResult, UiViewsGetResultRevision, UiViewsListParams,
    UiViewsListResult, UiViewsListResultQuotas, UiViewsPinParams, UiViewsRenameParams, UiViewsSaveParams,
    UiViewsSaveResult, validate_ui_spec,
};
use orrery_store::{
    UI_VIEW_PURGE_REMAINS, UiViewAppendOptions, UiViewJournal, UiViewPurgeRemainder, UiViewPurgeResult, WriteGuard,
};

use crate::caller::{UiAuthority, UiCaller, UiCallerVia};
use crate::data::UiDataViews;
use crate::feedback::{ui_feedback_item, ui_spec_node_ids};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How often a running daemon looks for drafts that expired.
const SWEEP_MS: u64 = 60 * 60 * 1000;
/// How long a daemon that does not write trusts what it read: another process may be the writer.
const READ_ONLY_FRESH_MS: i64 = 2000;

pub struct UiViewServiceOptions {
    pub journal: Rc<dyn UiViewJournal>,
    /// A daemon that must not write (`--read-only`): it answers the reads from the journal as it
    /// stands, re-read every couple of seconds, and never removes an expired draft. Absent, the daemon's
    /// server decides: one without a control model reads views and writes none.
    pub read_only: Option<bool>,
    pub clock: Rc<dyn Clock>,
    pub logger: Option<Rc<dyn Logger>>,
    /// Narrower bounds, for a test that cannot write a hundred views.
    pub quotas: UiViewOwnerQuotas,
}

impl UiViewServiceOptions {
    pub fn new(journal: Rc<dyn UiViewJournal>) -> Self {
        UiViewServiceOptions {
            journal,
            read_only: None,
            clock: system_clock(),
            logger: None,
            quotas: UiViewOwnerQuotas::default(),
        }
    }
}

/// The bounds this service holds an owner to; the defaults are `UI_VIEW_QUOTAS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiViewOwnerQuotas {
    pub views: i64,
    pub drafts: i64,
    pub draft_days: i64,
}

impl Default for UiViewOwnerQuotas {
    fn default() -> Self {
        UiViewOwnerQuotas {
            views: UI_VIEW_QUOTAS.views,
            drafts: UI_VIEW_QUOTAS.drafts,
            draft_days: UI_VIEW_QUOTAS.draft_days,
        }
    }
}

/// One change to one view, told to this process's listeners. The owner stays in the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiViewChange {
    pub view_id: String,
    pub owner: String,
    /// The view journal's last sequence number after the change.
    pub seq: i64,
    pub at: String,
}

/// One revision's spec that validated on this daemon ([`UiViewService::validated`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedUiView {
    pub view_id: String,
    pub revision: i64,
    pub digest: String,
    pub spec: UiReadSpec,
}

#[derive(Clone, Default)]
pub struct UiViewSaveOptions {
    /// Asked under the view journal's write lock with nothing written yet (a covered coordinator
    /// revision's last check, #1974): an error refuses the save, and the view is left as it was.
    pub guard: Option<WriteGuard>,
}

/// A refusal: `UI_VIEW_INVALID`, with `reason` and `details`' own members in its details.
fn invalid(reason: &str, message: impl AsRef<str>, details: Json) -> OrreryError {
    let mut all = json!({ "reason": reason });
    if let (Json::Object(all), Json::Object(details)) = (&mut all, details) {
        all.extend(details);
    }
    OrreryError::new(ErrorCode::UiViewInvalid, message).with_details(all)
}

/// The one answer for a view this caller has none of: another principal's, a deleted one, an id
/// nobody used. The message and details are built from the id the caller sent and nothing else.
fn missing(view_id: &str) -> OrreryError {
    invalid("missing", format!("no view {view_id}"), json!({ "viewId": view_id }))
}

fn revision_missing(view_id: &str, revision: i64) -> OrreryError {
    invalid(
        "revision-missing",
        format!("view {view_id} holds no revision {revision}"),
        json!({ "viewId": view_id, "revision": revision }),
    )
}

/// No bound actor is no call: the guard always binds one, so this is an embedder's mistake.
fn unauthenticated() -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, "views need an authenticated caller")
}

fn required(actor: Option<&MutationActor>) -> Result<&MutationActor> {
    actor.ok_or_else(unauthenticated)
}

/// The same for a write, which needs to know what the caller may do as well as who it is.
fn required_caller(caller: Option<&UiCaller>) -> Result<&UiCaller> {
    caller.ok_or_else(unauthenticated)
}

fn credential_of(caller: &UiCaller) -> Option<String> {
    caller.actor.credential_id.clone().filter(|id| !id.is_empty())
}

/// The author of a save, from the verified caller: the person with owner authority, an agent
/// without it. The credential the call came through is recorded either way, and for an agent the
/// route the daemon verified (#1973), with the thread only when its own gateway bound one.
fn author_of(caller: &UiCaller) -> UiViewAuthor {
    match caller.authority {
        UiAuthority::Owner => person(caller).into(),
        UiAuthority::Proposer => UiViewAuthorAgent {
            principal: caller.actor.principal_id.clone(),
            credential_id: credential_of(caller),
            via: caller.via.as_ref().map(recorded_route),
        }
        .into(),
    }
}

fn recorded_route(via: &UiCallerVia) -> UiViewAuthorAgentVia {
    let (thread_id, action_id) = match via {
        UiCallerVia::Credential => (None, None),
        UiCallerVia::Coordinator { thread_id, action_id } => (thread_id.clone(), action_id.clone()),
    };
    UiViewAuthorAgentVia {
        route: Some(via.route().to_owned()),
        thread_id,
        action_id,
    }
}

fn person(caller: &UiCaller) -> UiViewAuthorPerson {
    UiViewAuthorPerson {
        principal: caller.actor.principal_id.clone(),
        credential_id: credential_of(caller),
    }
}

/// The person behind one of their own decisions (activate, pin, unpin, rename, delete). The guard
/// has required `ui.manage`; this refuses again, so no such event is written for a proposer.
fn person_of(caller: Option<&UiCaller>) -> Result<UiViewAuthorPerson> {
    let who = required_caller(caller)?;
    match who.authority {
        UiAuthority::Owner => Ok(person(who)),
        UiAuthority::Proposer => Err(auth_forbidden()),
    }
}

/// A view that exists, with the `seq` its journal gives next.
#[derive(Clone)]
struct Live {
    view: Arc<UiView>,
    next_seq: i64,
}

fn live(state: &UiViewState) -> Option<Live> {
    state.view.as_ref().map(|view| Live {
        view: view.clone(),
        next_seq: state.next_seq,
    })
}

/// Settles a write's place in the queue however the write ends.
struct Turn(Resolver<()>);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.resolve(());
    }
}

struct Inner {
    options: UiViewServiceOptions,
    /// Every view that exists, by id. Written through on each append; this process is the writer.
    states: RefCell<IndexMap<String, Live>>,
    loading: RefCell<Option<Promise<Result<()>>>>,
    loaded_at: Cell<i64>,
    /// Writes run one at a time, so a quota is checked against the views the write will follow.
    /// This settles when the last one so far has ended.
    tail: RefCell<Promise<()>>,
    listeners: Listeners<UiViewChange>,
    timer: RefCell<Option<Timeout>>,
    closed: Cell<bool>,
}

/// Clones are the same service.
#[derive(Clone)]
pub struct UiViewService(Rc<Inner>);

impl UiViewService {
    pub fn new(options: UiViewServiceOptions) -> Self {
        UiViewService(Rc::new(Inner {
            options,
            states: RefCell::default(),
            loading: RefCell::default(),
            loaded_at: Cell::new(0),
            tail: RefCell::new(Promise::resolved(())),
            listeners: Listeners::new(),
            timer: RefCell::default(),
            closed: Cell::new(false),
        }))
    }

    /// Whether this service answers the writes.
    pub fn writable(&self) -> bool {
        !self.0.options.read_only.unwrap_or(false)
    }

    /// Remove the drafts that expired while the daemon was down, then look again on a timer, which
    /// never keeps the service alive. Reading a store that holds no views leaves it as it was.
    pub fn start(&self) {
        if !self.writable() || self.0.timer.borrow().is_some() || self.0.closed.get() {
            return;
        }
        self.sweep_later();
    }

    /// Sweep now, and again after `SWEEP_MS`.
    fn sweep_later(&self) {
        let (me, sweeping) = (self.clone(), self.sweep());
        orrery_base::spawn(async move {
            if let Err(error) = sweeping.await {
                me.warn("sweep", "drafts", error.message());
            }
        });
        let weak = Rc::downgrade(&self.0);
        let next = Timeout::new(SWEEP_MS, move || {
            if let Some(inner) = weak.upgrade() {
                UiViewService(inner).sweep_later();
            }
        });
        *self.0.timer.borrow_mut() = Some(next);
    }

    /// Stop the timer and wait for the write in flight.
    pub async fn close(&self) {
        self.0.closed.set(true);
        self.0.timer.take();
        let tail = self.0.tail.borrow().clone();
        tail.await;
    }

    // Reads.

    pub async fn list(&self, params: UiViewsListParams, actor: Option<&MutationActor>) -> Result<UiViewsListResult> {
        let owner = required(actor)?.principal_id.clone();
        self.fresh().await?;
        let mut views = Vec::new();
        for state in self.0.states.borrow().values() {
            let view = &*state.view;
            let shown = view.owner == owner
                && params.status.is_none_or(|status| view.status == status)
                && params.pinned.is_none_or(|pinned| view.pinned == pinned)
                && (params.thread_id.is_none() || thread_of(view) == params.thread_id.as_deref());
            if shown {
                views.push(self.summary(state)?);
            }
        }
        views.sort_by(|a, b| string::compare(&b.updated_at, &a.updated_at).then_with(|| string::compare(&a.id, &b.id)));
        let quotas = &self.0.options.quotas;
        Ok(UiViewsListResult {
            views,
            quotas: UiViewsListResultQuotas {
                views: quotas.views,
                drafts: quotas.drafts,
                revisions: UI_VIEW_QUOTAS.revisions,
                draft_days: quotas.draft_days,
            },
            as_of: self.iso_now(),
        })
    }

    pub async fn get(&self, params: UiViewsGetParams, actor: Option<&MutationActor>) -> Result<UiViewsGetResult> {
        let owner = required(actor)?.principal_id.clone();
        self.fresh().await?;
        let state = self.owned(&owner, &params.view_id)?;
        let number = params.revision.unwrap_or(state.view.current_revision);
        let revision =
            ui_view_revision(&state.view, number).ok_or_else(|| revision_missing(&params.view_id, number))?;
        // The journal checked this text when it was appended: canonical JSON of an object.
        let spec = parse(&revision.spec).map_err(OrreryError::foreign)?;
        // Validated again on the way out: a spec saved under another build's catalog is said to be one.
        let issues = validate_ui_spec(&spec, NewerMinor::Refuse).err();
        let UiViewRevisionInfo {
            number,
            digest,
            author,
            at,
            note,
            addresses,
        } = info(revision);
        Ok(UiViewsGetResult {
            view: self.summary(&state)?,
            revision: UiViewsGetResultRevision {
                number,
                digest,
                author,
                at,
                note,
                addresses,
                spec: match spec {
                    Json::Object(spec) => spec.into_iter().collect(),
                    _ => IndexMap::new(),
                },
                issues: issues.map(|issues| issues.into_iter().map(Into::into).collect()),
            },
            history: state.view.revisions.iter().map(info).collect(),
            as_of: self.iso_now(),
        })
    }

    /// One revision's spec, validated, for something that is about to act on it as the caller (the
    /// data query, #1968). The same ownership rule as `get`: a view that is not the caller's is
    /// `missing`. A stored spec this daemon's validator no longer accepts is refused with reason
    /// `spec` and its issues, so nothing downstream ever runs on a spec that did not validate here.
    pub async fn validated(
        &self,
        view_id: &str,
        revision: i64,
        actor: Option<&MutationActor>,
    ) -> Result<ValidatedUiView> {
        let owner = required(actor)?.principal_id.clone();
        self.fresh().await?;
        let state = self.owned(&owner, view_id)?;
        let revision = ui_view_revision(&state.view, revision).ok_or_else(|| revision_missing(view_id, revision))?;
        let spec = parse(&revision.spec).map_err(OrreryError::foreign)?;
        let valid = validate_ui_spec(&spec, NewerMinor::Refuse).map_err(refused_spec)?;
        Ok(ValidatedUiView {
            view_id: view_id.to_owned(),
            revision: revision.number,
            digest: revision.digest.clone(),
            spec: valid.spec,
        })
    }

    /// The comments on one of the caller's own views (#1972), oldest first: every one the view
    /// holds, or only the open or only the resolved ones.
    pub async fn feedback_list(
        &self,
        params: UiFeedbackListParams,
        actor: Option<&MutationActor>,
    ) -> Result<UiFeedbackListResult> {
        let owner = required(actor)?.principal_id.clone();
        self.fresh().await?;
        let state = self.owned(&owner, &params.view_id)?;
        let feedback = state.view.feedback.iter();
        let feedback = feedback.filter(|item| params.open.is_none_or(|open| item.resolved_at.is_none() == open));
        Ok(UiFeedbackListResult {
            view: self.summary(&state)?,
            feedback: feedback.map(ui_feedback_item).collect(),
            as_of: self.iso_now(),
        })
    }

    // Writes. Each is the caller's own, over a view the caller owns.

    pub async fn save(
        &self,
        params: UiViewsSaveParams,
        caller: Option<&UiCaller>,
        options: UiViewSaveOptions,
    ) -> Result<UiViewsSaveResult> {
        let who = required_caller(caller)?;
        let owner = who.actor.principal_id.clone();
        // Before anything is read or queued: a spec that does not validate changes nothing.
        let valid = validate_ui_spec(&params.spec, NewerMinor::Refuse).map_err(refused_spec)?;
        let SealedUiSpec { spec, digest } = seal_ui_spec(&to_value(&valid.spec))?;
        // From the call the guard verified and nothing the request said: the person's own save only
        // with owner authority, an agent's for every other caller. Neither moves the current revision.
        let author = author_of(who);

        self.write(move |me| async move {
            let created = params.view_id.is_none();
            let (view_id, payload) = match params.view_id {
                None => {
                    me.admit(&owner)?;
                    let view_id = new_id_at(IdPrefix::UiView, me.now().try_into().unwrap_or(0));
                    let payload: UiViewEventPayload = UiViewEventViewCreated {
                        view_id: view_id.clone(),
                        owner,
                        title: valid.spec.title,
                        spec,
                        digest,
                        note: params.note,
                    }
                    .into();
                    (view_id, payload)
                }
                Some(view_id) => {
                    let Live { view, .. } = me.owned(&owner, &view_id)?;
                    let expected = params.expected_revision;
                    let Some(expected) = expected.filter(|expected| *expected == view.latest_revision) else {
                        return Err(stale(&view, expected));
                    };
                    let latest = ui_view_revision(&view, view.latest_revision);
                    if latest.is_some_and(|latest| latest.digest == digest) {
                        return Err(invalid(
                            "unchanged",
                            format!(
                                "revision {} of view {view_id} is already this spec",
                                view.latest_revision
                            ),
                            json!({
                                "viewId": view_id,
                                "latestRevision": view.latest_revision,
                                "currentRevision": view.current_revision,
                            }),
                        ));
                    }
                    let payload: UiViewEventPayload = UiViewEventViewRevised {
                        number: expected + 1,
                        spec,
                        digest,
                        note: params.note,
                        // The open comments this revision says it addresses (#1972). The journal
                        // checks each is one.
                        addresses: params.addresses,
                    }
                    .into();
                    (view_id, payload)
                }
            };
            let input = UiViewEventInput { author, payload };
            let (state, _) = me.append(&view_id, input, options.guard).await?;
            // Past the quota the journal still carries what the view dropped: empty those events.
            if !created
                && state.view.revisions.len() as i64 >= UI_VIEW_QUOTAS.revisions
                && let Err(error) = me.0.options.journal.compact(&view_id).await
            {
                me.warn("compact", &view_id, error.message());
            }
            Ok(UiViewsSaveResult {
                view: me.summary(&state)?,
                revision: state.view.latest_revision,
                created,
                warnings: valid.warnings.into_iter().map(Into::into).collect(),
                as_of: me.iso_now(),
            })
        })
        .await
    }

    pub async fn activate(&self, params: UiViewsActivateParams, caller: Option<&UiCaller>) -> Result<UiViewResult> {
        let payload = UiViewEventViewActivated {
            revision: params.revision,
        };
        self.change(caller, params.view_id, payload.into()).await
    }

    pub async fn pin(&self, params: UiViewsPinParams, caller: Option<&UiCaller>) -> Result<UiViewResult> {
        self.change(caller, params.view_id, UiViewEventViewPinned {}.into())
            .await
    }

    pub async fn unpin(&self, params: UiViewsPinParams, caller: Option<&UiCaller>) -> Result<UiViewResult> {
        self.change(caller, params.view_id, UiViewEventViewUnpinned {}.into())
            .await
    }

    pub async fn rename(&self, params: UiViewsRenameParams, caller: Option<&UiCaller>) -> Result<UiViewResult> {
        let payload = UiViewEventViewRenamed { title: params.title };
        self.change(caller, params.view_id, payload.into()).await
    }

    /// The person's comment on a revision the view holds, or on one node of it (#1972). Written
    /// only for a caller with owner authority, and refused before the view is looked for: a
    /// proposer reads the comments and writes none, so a comment is the person's because of the
    /// call it came through, not because the record says so. The comment's id is the id of the
    /// journal event that recorded it.
    pub async fn feedback_add(
        &self,
        params: UiFeedbackAddParams,
        caller: Option<&UiCaller>,
    ) -> Result<UiFeedbackResult> {
        let person = person_of(caller)?;
        self.write(move |me| async move {
            let UiFeedbackAddParams {
                view_id,
                revision,
                node_id,
                text,
            } = params;
            let Live { view, .. } = me.owned(&person.principal, &view_id)?;
            let revision = ui_view_revision(&view, revision).ok_or_else(|| revision_missing(&view_id, revision))?;
            // An anchor is a node of the revision it was written on; an id that names none is refused.
            if let Some(node_id) = &node_id
                && !ui_spec_node_ids(&revision.spec).contains(node_id)
            {
                let number = revision.number;
                return Err(invalid(
                    "node-missing",
                    format!("revision {number} of view {view_id} has no component {node_id}"),
                    json!({ "viewId": view_id, "revision": number, "nodeId": node_id }),
                ));
            }
            // The journal drops the oldest resolved comment to make room, and refuses when none is.
            let limit = UI_VIEW_LIMITS.feedback;
            if view.feedback.len() as i64 >= limit && open_ui_view_feedback(&view).len() == view.feedback.len() {
                return Err(invalid(
                    "quota",
                    format!("view {view_id} already holds {limit} open comments; resolve one first"),
                    json!({ "viewId": view_id, "quota": "feedback", "limit": limit }),
                ));
            }
            let payload = UiViewEventViewFeedbackAdded {
                revision: revision.number,
                node_id,
                text,
            };
            let input = UiViewEventInput::new(person, payload);
            let (state, event) = me.append(&view_id, input, None).await?;
            me.feedback_result(&state, &event.id)
        })
        .await
    }

    /// The person says a comment is dealt with (#1972). Only they do: no revision resolves one, and
    /// a caller without owner authority is refused before the view is looked for.
    pub async fn feedback_resolve(
        &self,
        params: UiFeedbackResolveParams,
        caller: Option<&UiCaller>,
    ) -> Result<UiFeedbackResult> {
        let person = person_of(caller)?;
        self.write(move |me| async move {
            let UiFeedbackResolveParams { view_id, feedback_id } = params;
            me.owned(&person.principal, &view_id)?;
            let payload = UiViewEventViewFeedbackResolved {
                feedback_id: feedback_id.clone(),
            };
            let input = UiViewEventInput::new(person, payload);
            let (state, _) = me.append(&view_id, input, None).await?;
            me.feedback_result(&state, &feedback_id)
        })
        .await
    }

    pub async fn delete(&self, params: UiViewsDeleteParams, caller: Option<&UiCaller>) -> Result<UiViewsDeleteResult> {
        // Before the view is looked for: a proposer learns nothing about a view by asking to delete it.
        let person = person_of(caller)?;
        self.write(move |me| async move {
            let view_id = params.view_id;
            me.owned(&person.principal, &view_id)?;
            let purged = me.remove(&view_id, person.into(), None).await?;
            Ok(UiViewsDeleteResult {
                view_id,
                purged: purged.rewritten as i64,
                remains: purged.remains.iter().copied().map(remains).collect(),
                as_of: me.iso_now(),
            })
        })
        .await
    }

    // Changes, for `ui.changed`.

    /// Every change this process writes, with its owner. Stays inside the daemon.
    pub fn on_change(&self, listener: impl Fn(&UiViewChange) + 'static) -> Subscription {
        self.0.listeners.subscribe(listener)
    }

    /// The change seam for one subscriber: only changes to views `viewer` (read as each change
    /// lands) owns. A change to another principal's view is not told to them at all. A frame names
    /// the view, its journal's position and when; the owner stays here.
    pub fn changes_for(&self, viewer: impl Fn() -> Option<String> + 'static) -> ChangeFeed {
        let (me, viewer) = (self.clone(), Rc::new(viewer));
        Rc::new(move |announce| {
            let viewer = viewer.clone();
            me.on_change(move |change| {
                let UiViewChange {
                    view_id,
                    owner,
                    seq,
                    at,
                } = change;
                if viewer().as_ref() == Some(owner) {
                    let params = json!({ "viewId": view_id, "seq": seq, "at": at });
                    announce(NotificationMethod::UiChanged, params);
                }
            })
        })
    }

    /// Remove every draft nobody kept within the time a draft is given. Returns how many it removed.
    /// A read-only daemon removes nothing. It is in the queue of writes from this call on, so a
    /// `close` after it waits for it.
    pub fn sweep(&self) -> Promise<Result<usize>> {
        if !self.writable() {
            return Promise::resolved(Ok(0));
        }
        let me = self.clone();
        Promise::start(async move { me.write(UiViewService::remove_expired).await })
    }

    async fn remove_expired(self) -> Result<usize> {
        let cutoff = self.now();
        let states: Vec<Live> = self.0.states.borrow().values().cloned().collect();
        let mut removed = 0;
        for Live { view, .. } in states {
            if view.status != UiViewStatus::Draft || self.expiry(&view).is_some_and(|expiry| expiry > cutoff) {
                continue;
            }
            let expired = Some(UiViewEventViewDeletedReason::Expired);
            match self.remove(&view.id, UiViewAuthorSystem {}.into(), expired).await {
                Ok(_) => removed += 1,
                Err(error) => self.warn("expire", &view.id, error.message()),
            }
        }
        Ok(removed)
    }

    // Internals.

    /// `payload` is one of the four changes only the view's owner makes: `view.activated`,
    /// `view.pinned`, `view.unpinned` or `view.renamed`.
    async fn change(
        &self,
        caller: Option<&UiCaller>,
        view_id: String,
        payload: UiViewEventPayload,
    ) -> Result<UiViewResult> {
        let caller = caller.cloned();
        self.write(move |me| async move {
            // Before the view is looked for: a proposer learns nothing about a view by asking to change it.
            let person = person_of(caller.as_ref())?;
            me.owned(&person.principal, &view_id)?;
            let (state, _) = me
                .append(&view_id, UiViewEventInput::new(person, payload), None)
                .await?;
            Ok(UiViewResult {
                view: me.summary(&state)?,
                as_of: me.iso_now(),
            })
        })
        .await
    }

    /// The view `owner` holds under `view_id`, or the one refusal for every other case.
    fn owned(&self, owner: &str, view_id: &str) -> Result<Live> {
        let states = self.0.states.borrow();
        let state = states.get(view_id).filter(|state| state.view.owner == owner);
        state.cloned().ok_or_else(|| missing(view_id))
    }

    /// Refuse a new view past the owner's quotas. A new view is a draft.
    fn admit(&self, owner: &str) -> Result<()> {
        let (mut views, mut drafts) = (0, 0);
        for Live { view, .. } in self.0.states.borrow().values() {
            if view.owner != owner {
                continue;
            }
            views += 1;
            if view.status == UiViewStatus::Draft {
                drafts += 1;
            }
        }
        let quotas = &self.0.options.quotas;
        if views >= quotas.views {
            return Err(invalid(
                "quota",
                format!("you already have {views} views, the most a person keeps; delete one first"),
                json!({ "quota": "views", "limit": quotas.views }),
            ));
        }
        if drafts >= quotas.drafts {
            return Err(invalid(
                "quota",
                format!("you already have {drafts} drafts; keep or delete one first"),
                json!({ "quota": "drafts", "limit": quotas.drafts }),
            ));
        }
        Ok(())
    }

    /// The comment `feedback_id` as `state` holds it, with its view: what add and resolve answer.
    fn feedback_result(&self, state: &Live, feedback_id: &str) -> Result<UiFeedbackResult> {
        let view = &state.view;
        let item = view.feedback.iter().find(|candidate| candidate.id == feedback_id);
        let item = item.ok_or_else(|| {
            let message = format!("view journal {} did not replay comment {feedback_id}", view.id);
            OrreryError::new(ErrorCode::Internal, message).with_details(json!({ "viewId": view.id }))
        })?;
        Ok(UiFeedbackResult {
            feedback: ui_feedback_item(item),
            view: self.summary(state)?,
            as_of: self.iso_now(),
        })
    }

    /// Append one event, fold it into what this service holds, and tell the listeners. Answers the
    /// event as well: a comment's id is its event's.
    async fn append(
        &self,
        view_id: &str,
        input: UiViewEventInput,
        guard: Option<WriteGuard>,
    ) -> Result<(Live, UiViewEvent)> {
        let journal = &self.0.options.journal;
        let event = journal.append(view_id, input, UiViewAppendOptions { guard }).await;
        let event = event.map_err(|error| refusal(error, view_id))?;
        // Re-read, not folded here: the journal is the truth, and a quota may have dropped revisions.
        let state = journal.state(view_id).await?;
        let Some(state) = live(&state) else {
            let message = format!("view journal {view_id} did not replay to a view");
            return Err(OrreryError::new(ErrorCode::Internal, message).with_details(json!({ "viewId": view_id })));
        };
        self.0.states.borrow_mut().insert(view_id.to_owned(), state.clone());
        self.tell(view_id, &state.view.owner, &event);
        Ok((state, event))
    }

    /// Delete a view and empty its journal of everything that held text.
    async fn remove(
        &self,
        view_id: &str,
        author: UiViewAuthor,
        reason: Option<UiViewEventViewDeletedReason>,
    ) -> Result<UiViewPurgeResult> {
        let owner = self
            .0
            .states
            .borrow()
            .get(view_id)
            .map(|state| state.view.owner.clone());
        let journal = &self.0.options.journal;
        let input = UiViewEventInput::new(author, UiViewEventViewDeleted { reason });
        let event = journal.append(view_id, input, UiViewAppendOptions::default()).await;
        let event = event.map_err(|error| refusal(error, view_id))?;
        self.0.states.borrow_mut().shift_remove(view_id);
        if let Some(owner) = owner {
            self.tell(view_id, &owner, &event);
        }
        Ok(journal.purge(view_id).await.unwrap_or_else(|error| {
            // The view is gone either way; the next start empties what this could not.
            self.warn("purge", view_id, error.message());
            UiViewPurgeResult {
                rewritten: 0,
                remains: UI_VIEW_PURGE_REMAINS,
            }
        }))
    }

    fn tell(&self, view_id: &str, owner: &str, event: &UiViewEvent) {
        self.0.listeners.emit(&UiViewChange {
            view_id: view_id.to_owned(),
            owner: owner.to_owned(),
            seq: event.seq,
            at: event.at.clone(),
        });
    }

    /// Run `run` once every write asked for before it has ended. It takes its place when this is
    /// first polled, and from then on finishes whether or not its caller waits.
    async fn write<T, F, Fut>(&self, run: F) -> Result<T>
    where
        T: 'static,
        F: FnOnce(UiViewService) -> Fut + 'static,
        Fut: Future<Output = Result<T>> + 'static,
    {
        if !self.writable() {
            let message = "this daemon is read-only and keeps no views";
            return Err(OrreryError::new(ErrorCode::NotSupported, message));
        }
        let (ended, resolver) = Promise::with_resolver();
        let (before, turn) = (self.0.tail.replace(ended), Turn(resolver));
        let me = self.clone();
        finish(async move {
            let _turn = turn;
            before.await;
            me.fresh().await?;
            run(me).await
        })
        .await
    }

    /// Load the journals once; a daemon that does not write reads them again when they may have moved.
    fn fresh(&self) -> Promise<Result<()>> {
        let mut loading = self.0.loading.borrow_mut();
        if !self.writable() && self.now() - self.0.loaded_at.get() > READ_ONLY_FRESH_MS {
            *loading = None;
        }
        let load = || {
            let me = self.clone();
            Promise::spawn(async move {
                let loaded = me.load().await;
                if loaded.is_err() {
                    me.0.loading.take();
                }
                loaded
            })
        };
        loading.get_or_insert_with(load).clone()
    }

    async fn load(&self) -> Result<()> {
        let journal = &self.0.options.journal;
        let mut states = IndexMap::new();
        for view_id in journal.list().await? {
            let state = match journal.state(&view_id).await {
                Ok(state) => state,
                Err(error) => {
                    // One journal that does not replay is one view nobody can open, not a daemon
                    // without views.
                    self.warn("read", &view_id, error.message());
                    continue;
                }
            };
            if let Some(live) = live(&state) {
                // A view whose current revision a rewrite emptied was changed by hand: not readable.
                if state.hollow.contains(&live.view.current_revision) {
                    self.warn("read", &view_id, "current revision is empty");
                } else {
                    states.insert(view_id, live);
                }
            } else if state.deleted.is_some() && self.writable() {
                // A delete that stopped before its purge: finish it. Already purged rewrites nothing.
                if let Err(error) = journal.purge(&view_id).await {
                    self.warn("purge", &view_id, error.message());
                }
            }
        }
        *self.0.states.borrow_mut() = states;
        self.0.loaded_at.set(self.now());
        Ok(())
    }

    /// When a draft is removed: the given days after it last changed. `None` when the journal's time
    /// is not one (`NaN`).
    fn expiry(&self, view: &UiView) -> Option<i64> {
        Some(date::parse(&view.updated_at)? + self.0.options.quotas.draft_days * DAY_MS)
    }

    fn summary(&self, state: &Live) -> Result<UiViewSummary> {
        let view = &*state.view;
        let expires_at = match view.status {
            // `toISOString()` of a time that is none throws.
            UiViewStatus::Draft => {
                let expiry = self.expiry(view).filter(|expiry| expiry.abs() <= date::MAX_TIME);
                Some(date::to_iso_string(
                    expiry.ok_or_else(|| OrreryError::plain("Invalid time value"))?,
                ))
            }
            UiViewStatus::Kept => None,
        };
        let latest = match ui_view_revision(view, view.latest_revision) {
            Some(latest) => UiViewSummaryLatest {
                author: latest.author.clone(),
                at: latest.at.clone(),
            },
            None => UiViewSummaryLatest {
                author: UiViewAuthorSystem {}.into(),
                at: view.updated_at.clone(),
            },
        };
        Ok(UiViewSummary {
            id: view.id.clone(),
            title: view.title.clone(),
            status: view.status,
            pinned: view.pinned,
            current_revision: view.current_revision,
            latest_revision: view.latest_revision,
            latest,
            seq: state.next_seq - 1,
            created_at: view.created_at.clone(),
            updated_at: view.updated_at.clone(),
            expires_at,
            open_feedback: Some(open_ui_view_feedback(view).len() as i64),
            thread_id: thread_of(view).map(str::to_owned),
        })
    }

    fn warn(&self, what: &str, view_id: &str, error: &str) {
        if let Some(logger) = &self.0.options.logger {
            logger.warn(
                &format!("view journal: could not {what} {view_id}"),
                json!({ "viewId": view_id, "error": error }),
            );
        }
    }

    fn now(&self) -> i64 {
        self.0.options.clock.now()
    }

    fn iso_now(&self) -> String {
        self.0.options.clock.iso_now()
    }
}

/// What the data query reads of a view (#1968): the bindings of a revision that validated here.
#[async_trait(?Send)]
impl UiDataViews for UiViewService {
    async fn validated_data(
        &self,
        view_id: &str,
        revision: i64,
        actor: Option<&MutationActor>,
    ) -> Result<IndexMap<String, UiBinding>> {
        Ok(self.validated(view_id, revision, actor).await?.spec.data)
    }
}

/// The coordinator thread a view belongs to (#1973): the thread of the newest revision it holds
/// that the daemon's own gateway saved for a thread's session. Read only from what this service
/// recorded of a verified call (`author_of`): a revision by any other route binds no thread, and
/// no request names one. A view no thread proposed has none.
///
/// It says where a proposal came from and selects in a list. It is not a record that anyone
/// approved anything, and nothing here reads it as one.
fn thread_of(view: &UiView) -> Option<&str> {
    view.revisions.iter().rev().find_map(|revision| match &revision.author {
        UiViewAuthor::Agent(UiViewAuthorAgent { via: Some(via), .. })
            if via.route.as_deref() == Some("coordinator") =>
        {
            via.thread_id.as_deref()
        }
        UiViewAuthor::Agent(_) | UiViewAuthor::Person(_) | UiViewAuthor::System(_) => None,
    })
}

fn info(revision: &UiViewRevision) -> UiViewRevisionInfo {
    UiViewRevisionInfo {
        number: revision.number,
        digest: revision.digest.clone(),
        author: revision.author.clone(),
        at: revision.at.clone(),
        note: revision.note.clone(),
        addresses: Some(revision.addresses.clone()).filter(|addresses| !addresses.is_empty()),
    }
}

fn remains(copy: UiViewPurgeRemainder) -> UiViewsDeleteResultRemains {
    match copy {
        UiViewPurgeRemainder::Backups => UiViewsDeleteResultRemains::Backups,
        UiViewPurgeRemainder::ExportedCopies => UiViewsDeleteResultRemains::ExportedCopies,
    }
}

fn refused_spec(issues: Vec<UiSpecIssue>) -> OrreryError {
    let count = match issues.len() {
        1 => "1 issue".to_owned(),
        many => format!("{many} issues"),
    };
    let first = issues.first().map(|first| format!(": {}", first.message));
    invalid(
        "spec",
        format!("the spec does not validate ({count}){}", first.unwrap_or_default()),
        json!({ "issues": to_value(&issues) }),
    )
}

fn stale(view: &UiView, expected: Option<i64>) -> OrreryError {
    // The schema takes no `viewId` without an `expectedRevision`; a template literal writes one that is
    // absent as `undefined`.
    let expected = expected.map_or_else(|| "undefined".to_owned(), |expected| expected.to_string());
    invalid(
        "revision-stale",
        format!(
            "view {} is at revision {}, not {expected}; read it again before saving",
            view.id, view.latest_revision
        ),
        json!({
            "viewId": view.id,
            "latestRevision": view.latest_revision,
            "currentRevision": view.current_revision,
        }),
    )
}

/// A journal refusal as this service answers it. A view that was deleted under the call is the
/// same `missing` as any other view the caller has none of; a reason a caller can act on is said in
/// this service's words; one only the journal's own bookkeeping can give (a sequence, a rewrite) is not
/// the caller's to fix and stays as it was.
fn refusal(error: OrreryError, view_id: &str) -> OrreryError {
    use UiViewRefusal as R;
    let Some(reason) = ui_view_refusal(&error) else {
        return error;
    };
    match reason {
        R::Deleted | R::Missing => return missing(view_id),
        R::Sequence | R::Exists | R::Redacted | R::Author | R::NotDeleted => return error,
        R::Spec | R::Quota | R::RevisionStale | R::RevisionMissing | R::Unchanged | R::FeedbackMissing => {}
    }
    let mut details = json!({ "viewId": view_id });
    for name in ["latestRevision", "currentRevision", "revision", "limit", "feedbackId"] {
        if let Some(value) = error.detail(name) {
            details[name] = value.clone();
        }
    }
    // The journal's message leads with its own sequence number and event type: drop that prefix.
    let message = orrery_js::regexp!(r"^view journal #\d+ \([\w.]+\): ").replace(error.message(), "");
    invalid(reason.as_str(), message, details)
}
