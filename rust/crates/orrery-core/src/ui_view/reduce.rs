//! Folding a view's journal into the view a reader sees (#1966, incubating flag `agent-ui`).
//!
//! As the memory journal's fold does (memory/reduce.rs), `apply_ui_view_event` never changes the
//! state it is given, and an event that does not apply to the state it follows fails with
//! `UI_VIEW_INVALID` and a `reason` (`UiViewRefusal`). The store checks an event this way before
//! appending it, so a journal on disk replays cleanly.
//!
//! What the fold holds, whoever calls it:
//! - A view's journal is written by its owner. A `person` or `agent` event from another principal
//!   is refused.
//! - Only a person's own event keeps a draft, moves the current revision, pins, unpins, renames,
//!   comments or resolves. An `agent` event can create a draft or add a revision, and a revision
//!   never becomes current by itself. The `system` can only delete a draft nobody kept.
//! - A view holds `UI_VIEW_LIMITS.revisions` revisions; a new one past that drops the oldest that
//!   is neither current nor the latest.
//!
//! Two rewrites leave `view.redacted` events behind, and both replay to the state the journal had:
//! - A **compaction** empties the revisions the quota already dropped. While a compacted journal
//!   replays, such a revision is *hollow*: its number is counted, so the same revisions are dropped
//!   at the same events, and it has no spec. Every hollow revision is dropped again by the end.
//! - A **purge** of a deleted view empties everything that held text. From its redacted
//!   `view.created` to its `view.deleted` the view is a placeholder (id, owner, created) that the
//!   events in between only step past: what they said was checked when they were appended, and a
//!   deleted view has no state left for them to change.

use std::collections::HashSet;
use std::sync::Arc;

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_model::{
    UI_VIEW_LIMITS, UiView, UiViewAuthor, UiViewEvent, UiViewEventPayload, UiViewEventViewCreated,
    UiViewEventViewDeletedReason, UiViewEventViewFeedbackAdded, UiViewEventViewRedacted,
    UiViewEventViewRedactedViewCreated, UiViewEventViewRedactedViewFeedbackAdded, UiViewEventViewRedactedViewRenamed,
    UiViewEventViewRedactedViewRevised, UiViewEventViewRevised, UiViewFeedback, UiViewRevision, UiViewStatus,
};

use super::check_ui_spec;

orrery_schema::string_enum! {
    /// Why the fold refused an event: `details.reason` of a `UI_VIEW_INVALID`.
    pub enum UiViewRefusal {
        /// Not the sequence number the journal expects next.
        Sequence = "sequence",
        /// No view yet: a journal starts with `view.created`.
        Missing = "missing",
        /// The view, or a comment under that id, already exists.
        Exists = "exists",
        /// The view was deleted; nothing follows a `view.deleted`.
        Deleted = "deleted",
        /// A redacted event where no rewrite could have left one, or a new change to a purged journal.
        Redacted = "redacted",
        /// The event's author may not write it: not the owner, or not a person.
        Author = "author",
        /// The spec is not canonical JSON of an object, or its digest is not its sha256.
        Spec = "spec",
        /// Over a bound in `UI_VIEW_LIMITS`.
        Quota = "quota",
        /// The revision number is not the latest plus one. `details` has `latestRevision` and
        /// `currentRevision`.
        RevisionStale = "revision-stale",
        /// The view holds no such revision.
        RevisionMissing = "revision-missing",
        /// The view holds no such comment, or it is already resolved where an open one is needed.
        FeedbackMissing = "feedback-missing",
        /// The event would change nothing (already kept, pinned, current, resolved, or the same title).
        Unchanged = "unchanged",
        /// A purge of a view that is not deleted.
        NotDeleted = "not-deleted",
    }
}

/// What remains of a deleted view: never its title, specs or comments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiViewTombstone {
    pub id: String,
    pub owner: String,
    pub created_at: String,
    pub deleted_at: String,
    pub deleted_by: UiViewAuthor,
    pub reason: Option<UiViewEventViewDeletedReason>,
}

/// A purged view between its redacted `view.created` and its `view.deleted`, while its journal
/// replays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiViewPlaceholder {
    pub id: String,
    pub owner: String,
    pub created_at: String,
}

/// The folded journal. `Default` is the empty state. The view is shared between copies until one
/// changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiViewState {
    /// The `seq` the next event must carry.
    pub next_seq: i64,
    /// The view, while it exists. Its `revisions` are whole: each has its spec.
    pub view: Option<Arc<UiView>>,
    /// Revision numbers a compaction emptied that this replay has not dropped yet, ascending. Empty
    /// once a journal is whole: a view whose `current_revision` is still listed here was damaged by
    /// hand, and a reader treats it as unreadable.
    pub hollow: Vec<i64>,
    /// A purged journal's view, until its `view.deleted` replays.
    pub purged: Option<UiViewPlaceholder>,
    pub deleted: Option<UiViewTombstone>,
}

/// Fold `events` onto `state` (`UiViewState::default()` to replay a whole journal).
pub fn reduce_ui_view<'a>(
    events: impl IntoIterator<Item = &'a UiViewEvent>,
    state: &UiViewState,
) -> Result<UiViewState> {
    events.into_iter().try_fold(state.clone(), apply)
}

/// The state after `event`. `state` itself never changes.
pub fn apply_ui_view_event(state: &UiViewState, event: &UiViewEvent) -> Result<UiViewState> {
    apply(state.clone(), event)
}

/// The `reason` of the fold's refusal, or `None` for any other error.
pub fn ui_view_refusal(error: &OrreryError) -> Option<UiViewRefusal> {
    if !error.is(ErrorCode::UiViewInvalid) {
        return None;
    }
    error
        .detail("reason")
        .and_then(Json::as_str)
        .and_then(UiViewRefusal::parse)
}

/// The revision `number` of `view`, when the view still holds it.
pub fn ui_view_revision(view: &UiView, number: i64) -> Option<&UiViewRevision> {
    view.revisions.iter().find(|revision| revision.number == number)
}

/// The comments on `view` nobody resolved yet, oldest first.
pub fn open_ui_view_feedback(view: &UiView) -> Vec<&UiViewFeedback> {
    view.feedback.iter().filter(|item| item.resolved_at.is_none()).collect()
}

/// `if (author.kind !== "system")`: whose event it is.
fn principal(author: &UiViewAuthor) -> Option<&str> {
    match author {
        UiViewAuthor::Person(person) => Some(&person.principal),
        UiViewAuthor::Agent(agent) => Some(&agent.principal),
        UiViewAuthor::System(_) => None,
    }
}

/// Whether a purged journal steps past `event`: it holds no text, and a deleted view has nothing to
/// change.
fn stepped_past(event: &UiViewEventPayload) -> bool {
    use UiViewEventPayload::*;
    match event {
        ViewActivated(_) | ViewKept(_) | ViewPinned(_) | ViewUnpinned(_) | ViewFeedbackResolved(_) => true,
        ViewRedacted(redacted) => !matches!(redacted, UiViewEventViewRedacted::ViewCreated(_)),
        ViewCreated(_) | ViewRevised(_) | ViewRenamed(_) | ViewFeedbackAdded(_) | ViewDeleted(_) => false,
    }
}

/// One event, as the fold refuses it.
struct Refuse<'a>(&'a UiViewEvent);

impl Refuse<'_> {
    fn because(&self, reason: UiViewRefusal, message: impl std::fmt::Display) -> OrreryError {
        self.with(reason, message, json!({}))
    }

    fn with(&self, reason: UiViewRefusal, message: impl std::fmt::Display, more: Json) -> OrreryError {
        let (seq, r#type) = (self.0.seq, self.0.event_type().as_str());
        let mut details = json!({ "reason": reason.as_str(), "seq": seq, "type": r#type });
        if let (Json::Object(details), Json::Object(more)) = (&mut details, more) {
            details.extend(more);
        }
        OrreryError::new(
            ErrorCode::UiViewInvalid,
            format!("view journal #{seq} ({type}): {message}"),
        )
        .with_details(details)
    }

    /// The owner's own event, written for the person or for an agent that proposes for them.
    fn unless_owned(&self, owner: &str, kinds: &[&str], what: &str) -> Result<()> {
        let author = &self.0.author;
        if !kinds.contains(&author.kind()) {
            return Err(self.because(UiViewRefusal::Author, format!("only {what}")));
        }
        if principal(author).is_some_and(|principal| principal != owner) {
            let message = format!("a view's journal is written by its owner, {owner}");
            return Err(self.because(UiViewRefusal::Author, message));
        }
        Ok(())
    }

    fn unless_sealed(&self, spec: &str, digest: &str) -> Result<()> {
        match check_ui_spec(spec, digest) {
            Some(problem) => Err(self.because(problem.reason, problem.message)),
            None => Ok(()),
        }
    }
}

const CREATES: &str = "a person or an agent creates a view";

fn apply(mut state: UiViewState, event: &UiViewEvent) -> Result<UiViewState> {
    let refuse = Refuse(event);
    if event.seq != state.next_seq {
        let message = format!("expected sequence number {}", state.next_seq);
        return Err(refuse.because(UiViewRefusal::Sequence, message));
    }
    if let Some(deleted) = &state.deleted {
        let message = format!("view {} was deleted", deleted.id);
        return Err(refuse.with(UiViewRefusal::Deleted, message, json!({ "viewId": deleted.id })));
    }
    state.next_seq += 1;
    let tombstone = |held: UiViewPlaceholder, reason: Option<UiViewEventViewDeletedReason>| UiViewState {
        next_seq: event.seq + 1,
        deleted: Some(UiViewTombstone {
            id: held.id,
            owner: held.owner,
            created_at: held.created_at,
            deleted_at: event.at.clone(),
            deleted_by: event.author.clone(),
            reason,
        }),
        ..UiViewState::default()
    };

    if let Some(purged) = &state.purged {
        if let UiViewEventPayload::ViewDeleted(deleted) = &event.payload {
            return Ok(tombstone(purged.clone(), deleted.reason));
        }
        if !stepped_past(&event.payload) {
            let message = "this journal was purged; only its deletion follows";
            return Err(refuse.with(UiViewRefusal::Redacted, message, json!({ "viewId": purged.id })));
        }
        return Ok(state);
    }

    let Some(mut shared) = state.view.take() else {
        return start(state, event, &refuse);
    };
    if let UiViewEventPayload::ViewDeleted(deleted) = &event.payload {
        // The daemon removes a draft nobody kept; anything a person kept is theirs to delete.
        if shared.status == UiViewStatus::Draft {
            let what = "a person or the daemon deletes a draft";
            refuse.unless_owned(&shared.owner, &["person", "system"], what)?;
        } else {
            refuse.unless_owned(&shared.owner, &["person"], "a person deletes a kept view")?;
        }
        let held = UiViewPlaceholder {
            id: shared.id.clone(),
            owner: shared.owner.clone(),
            created_at: shared.created_at.clone(),
        };
        return Ok(tombstone(held, deleted.reason));
    }
    let view = Arc::make_mut(&mut shared);
    change(view, &mut state.hollow, event, &refuse)?;
    view.updated_at = event.at.clone();
    state.view = Some(shared);
    Ok(state)
}

/// The first event of a journal: it creates the view, or did before a rewrite emptied it.
fn start(mut state: UiViewState, event: &UiViewEvent, refuse: &Refuse<'_>) -> Result<UiViewState> {
    let draft = |id: &str, owner: &str, title: &str, revisions: Vec<UiViewRevision>| {
        Some(Arc::new(UiView {
            id: id.to_owned(),
            owner: owner.to_owned(),
            title: title.to_owned(),
            status: UiViewStatus::Draft,
            pinned: false,
            current_revision: 1,
            latest_revision: 1,
            revisions,
            feedback: Vec::new(),
            created_at: event.at.clone(),
            updated_at: event.at.clone(),
        }))
    };
    match &event.payload {
        UiViewEventPayload::ViewCreated(created) => {
            let UiViewEventViewCreated {
                view_id,
                owner,
                title,
                spec,
                digest,
                note,
            } = created;
            refuse.unless_owned(owner, &["person", "agent"], CREATES)?;
            refuse.unless_sealed(spec, digest)?;
            let first = revision(event, 1, spec, digest, note.as_ref(), Vec::new());
            state.view = draft(view_id, owner, title, vec![first]);
        }
        UiViewEventPayload::ViewRedacted(UiViewEventViewRedacted::ViewCreated(created)) => {
            let UiViewEventViewRedactedViewCreated {
                view_id, owner, title, ..
            } = created;
            refuse.unless_owned(owner, &["person", "agent"], CREATES)?;
            // Without its title the view was purged; with it, only revision 1 was compacted away.
            match title {
                None => {
                    state.purged = Some(UiViewPlaceholder {
                        id: view_id.clone(),
                        owner: owner.clone(),
                        created_at: event.at.clone(),
                    });
                }
                Some(title) => {
                    state.hollow = vec![1];
                    state.view = draft(view_id, owner, title, Vec::new());
                }
            }
        }
        _ => return Err(refuse.because(UiViewRefusal::Missing, "a view's journal starts with view.created")),
    }
    Ok(state)
}

fn revision(
    event: &UiViewEvent,
    number: i64,
    spec: &str,
    digest: &str,
    note: Option<&String>,
    addresses: Vec<String>,
) -> UiViewRevision {
    UiViewRevision {
        number,
        spec: spec.to_owned(),
        digest: digest.to_owned(),
        author: event.author.clone(),
        at: event.at.clone(),
        note: note.filter(|note| !note.is_empty()).cloned(),
        addresses,
    }
}

/// What `event` does to a view that exists. A refusal may leave `view` half changed: the caller
/// drops it.
fn change(view: &mut UiView, hollow: &mut Vec<i64>, event: &UiViewEvent, refuse: &Refuse<'_>) -> Result<()> {
    let id = view.id.clone();
    let owner = view.owner.clone();
    let person = |what: &str| refuse.unless_owned(&owner, &["person"], &format!("a person {what}"));
    let unchanged = |message: String, more: Json| Err(refuse.with(UiViewRefusal::Unchanged, message, more));
    let holds = |view: &UiView, number: i64| {
        if hollow.contains(&number) || ui_view_revision(view, number).is_some() {
            return Ok(());
        }
        let message = format!("view {id} holds no revision {number}");
        let details = json!({ "viewId": id, "revision": number });
        Err(refuse.with(UiViewRefusal::RevisionMissing, message, details))
    };
    match &event.payload {
        UiViewEventPayload::ViewCreated(_) => {
            let message = format!("view {id} already exists");
            return Err(refuse.with(UiViewRefusal::Exists, message, json!({ "viewId": id })));
        }
        UiViewEventPayload::ViewRevised(revised) => {
            let UiViewEventViewRevised {
                number,
                spec,
                digest,
                note,
                addresses,
            } = revised;
            refuse.unless_sealed(spec, digest)?;
            let addresses = addresses.clone().unwrap_or_default();
            let whole = revision(event, *number, spec, digest, note.as_ref(), addresses.clone());
            revise(view, hollow, *number, &addresses, Some(whole), refuse)?;
        }
        UiViewEventPayload::ViewActivated(activated) => {
            person("chooses the current revision")?;
            let revision = activated.revision;
            holds(view, revision)?;
            if revision == view.current_revision && view.status == UiViewStatus::Kept {
                let details = json!({ "viewId": id, "revision": revision });
                return unchanged(format!("revision {revision} is already current"), details);
            }
            view.current_revision = revision;
            view.status = UiViewStatus::Kept;
        }
        UiViewEventPayload::ViewKept(_) => {
            person("keeps a view")?;
            if view.status == UiViewStatus::Kept {
                return unchanged(format!("view {id} is already kept"), json!({ "viewId": id }));
            }
            view.status = UiViewStatus::Kept;
        }
        UiViewEventPayload::ViewPinned(_) => {
            person("pins a view")?;
            if view.pinned {
                return unchanged(format!("view {id} is already pinned"), json!({ "viewId": id }));
            }
            view.pinned = true;
            view.status = UiViewStatus::Kept;
        }
        UiViewEventPayload::ViewUnpinned(_) => {
            person("unpins a view")?;
            if !view.pinned {
                return unchanged(format!("view {id} is not pinned"), json!({ "viewId": id }));
            }
            view.pinned = false;
        }
        UiViewEventPayload::ViewRenamed(renamed) => {
            person("renames a view")?;
            if renamed.title == view.title {
                return unchanged("that is already the title".to_owned(), json!({ "viewId": id }));
            }
            view.title = renamed.title.clone();
        }
        UiViewEventPayload::ViewFeedbackAdded(added) => {
            person("comments on a view")?;
            let UiViewEventViewFeedbackAdded {
                revision,
                node_id,
                text,
            } = added;
            holds(view, *revision)?;
            if view.feedback.iter().any(|item| item.id == event.id) {
                let details = json!({ "viewId": id, "feedbackId": event.id });
                let message = format!("comment {} already exists", event.id);
                return Err(refuse.with(UiViewRefusal::Exists, message, details));
            }
            if view.feedback.len() as i64 >= UI_VIEW_LIMITS.feedback {
                let Some(oldest) = view.feedback.iter().position(|item| item.resolved_at.is_some()) else {
                    let message = format!("view {id} already holds {} open comments", UI_VIEW_LIMITS.feedback);
                    return Err(refuse.with(UiViewRefusal::Quota, message, json!({ "viewId": id })));
                };
                view.feedback.remove(oldest);
            }
            view.feedback.push(UiViewFeedback {
                id: event.id.clone(),
                revision: *revision,
                node_id: node_id.clone().filter(|node| !node.is_empty()),
                text: text.clone(),
                author: event.author.clone(),
                at: event.at.clone(),
                addressed_in: None,
                resolved_at: None,
            });
        }
        UiViewEventPayload::ViewFeedbackResolved(resolved) => {
            person("resolves a comment")?;
            let feedback_id = &resolved.feedback_id;
            let Some(item) = view.feedback.iter_mut().find(|item| item.id == *feedback_id) else {
                let details = json!({ "viewId": id, "feedbackId": feedback_id });
                let message = format!("view {id} holds no comment {feedback_id}");
                return Err(refuse.with(UiViewRefusal::FeedbackMissing, message, details));
            };
            if item.resolved_at.is_some() {
                let message = format!("comment {feedback_id} is already resolved");
                return unchanged(message, json!({ "viewId": id }));
            }
            item.resolved_at = Some(event.at.clone());
        }
        // A live view's journal holds only compacted revisions; anything else redacted is a purge's.
        UiViewEventPayload::ViewRedacted(UiViewEventViewRedacted::ViewRevised(emptied)) => {
            let addresses = emptied.addresses.as_deref().unwrap_or_default();
            revise(view, hollow, emptied.number, addresses, None, refuse)?;
        }
        UiViewEventPayload::ViewRedacted(redacted) => {
            let message = format!("a redacted {} belongs to a purged journal", redacted.was());
            return Err(refuse.with(UiViewRefusal::Redacted, message, json!({ "viewId": id })));
        }
        // `apply` has taken it: a deleted view is a tombstone.
        UiViewEventPayload::ViewDeleted(_) => {}
    }
    Ok(())
}

/// A new revision, whole or hollow (`None`): every check and change that does not need its spec.
fn revise(
    view: &mut UiView,
    hollow: &mut Vec<i64>,
    number: i64,
    addresses: &[String],
    whole: Option<UiViewRevision>,
    refuse: &Refuse<'_>,
) -> Result<()> {
    refuse.unless_owned(
        &view.owner,
        &["person", "agent"],
        "a person or an agent adds a revision",
    )?;
    let (id, latest, current) = (&view.id, view.latest_revision, view.current_revision);
    if number != latest + 1 {
        let details = json!({ "viewId": id, "latestRevision": latest, "currentRevision": current });
        let message = format!("revision {number} does not follow the latest, {latest}");
        return Err(refuse.with(UiViewRefusal::RevisionStale, message, details));
    }
    let addressed: HashSet<&String> = addresses.iter().collect();
    if addressed.len() != addresses.len() {
        let message = "a revision addresses a comment once";
        return Err(refuse.because(UiViewRefusal::FeedbackMissing, message));
    }
    for feedback_id in addresses {
        let item = view.feedback.iter().find(|item| item.id == *feedback_id);
        if item.is_none_or(|item| item.resolved_at.is_some()) {
            let details = json!({ "viewId": id, "feedbackId": feedback_id });
            let message = format!("no open comment {feedback_id} to address");
            return Err(refuse.with(UiViewRefusal::FeedbackMissing, message, details));
        }
    }
    for item in &mut view.feedback {
        if addressed.contains(&item.id) {
            item.addressed_in = Some(number);
        }
    }
    match whole {
        Some(whole) => view.revisions.push(whole),
        None => hollow.push(number),
    }
    // The quota: drop the oldest that is neither current nor the one just written.
    while (view.revisions.len() + hollow.len()) as i64 > UI_VIEW_LIMITS.revisions {
        let held = (view.revisions.iter().map(|revision| revision.number)).chain(hollow.iter().copied());
        let Some(oldest) = held.filter(|held| *held != current && *held != number).min() else {
            break;
        };
        view.revisions.retain(|revision| revision.number != oldest);
        hollow.retain(|held| *held != oldest);
    }
    view.latest_revision = number;
    Ok(())
}

fn redacted(event: &UiViewEvent, payload: impl Into<UiViewEventViewRedacted>) -> UiViewEvent {
    let payload: UiViewEventViewRedacted = payload.into();
    UiViewEvent {
        id: event.id.clone(),
        seq: event.seq,
        at: event.at.clone(),
        author: event.author.clone(),
        payload: payload.into(),
    }
}

/// `events` with each one `rewrite` answers for replaced. `None` when it answers for none.
fn rewritten(
    events: &[UiViewEvent],
    rewrite: impl Fn(&UiViewEvent) -> Option<UiViewEvent>,
) -> Option<Vec<UiViewEvent>> {
    let changed: Vec<_> = events.iter().map(rewrite).collect();
    if changed.iter().all(Option::is_none) {
        return None;
    }
    let pairs = changed.into_iter().zip(events);
    Some(
        pairs
            .map(|(changed, event)| changed.unwrap_or_else(|| event.clone()))
            .collect(),
    )
}

/// A deleted view's journal with everything that held text emptied (#1966): its title, every spec,
/// digest and change note, every comment's text and anchor. Ids, numbers, times and authors stay,
/// so the purged journal replays to the same tombstone. `None` when nothing is left to empty.
/// A view that is not deleted is refused with `UI_VIEW_INVALID`, reason `not-deleted`.
pub fn purge_ui_view_events(events: &[UiViewEvent], purged_at: &str) -> Result<Option<Vec<UiViewEvent>>> {
    let state = reduce_ui_view(events, &UiViewState::default())?;
    if state.deleted.is_none() {
        let mut details = json!({ "reason": UiViewRefusal::NotDeleted.as_str() });
        if let Some(view) = &state.view {
            details["viewId"] = view.id.clone().into();
        }
        return Err(OrreryError::new(
            ErrorCode::UiViewInvalid,
            "a view is deleted before its journal is purged",
        )
        .with_details(details));
    }
    Ok(rewritten(events, |event| purged_event(event, purged_at)))
}

fn purged_event(event: &UiViewEvent, purged_at: &str) -> Option<UiViewEvent> {
    let purged_at = purged_at.to_owned();
    Some(match &event.payload {
        UiViewEventPayload::ViewCreated(created) => {
            let (view_id, owner) = (created.view_id.clone(), created.owner.clone());
            redacted(
                event,
                UiViewEventViewRedactedViewCreated::new(view_id, owner, purged_at),
            )
        }
        UiViewEventPayload::ViewRevised(revised) => redacted(
            event,
            UiViewEventViewRedactedViewRevised {
                number: revised.number,
                addresses: revised.addresses.clone(),
                purged_at,
            },
        ),
        UiViewEventPayload::ViewRenamed(_) => redacted(event, UiViewEventViewRedactedViewRenamed { purged_at }),
        UiViewEventPayload::ViewFeedbackAdded(added) => {
            let revision = added.revision;
            redacted(event, UiViewEventViewRedactedViewFeedbackAdded { revision, purged_at })
        }
        // A compaction kept the title, because the view was still there. A purge does not.
        UiViewEventPayload::ViewRedacted(UiViewEventViewRedacted::ViewCreated(created)) if created.title.is_some() => {
            redacted(
                event,
                UiViewEventViewRedactedViewCreated {
                    title: None,
                    ..created.clone()
                },
            )
        }
        _ => return None,
    })
}

/// A live view's journal with the specs of the revisions it no longer holds emptied (#1966): the
/// quota dropped them from the view, and this drops their text from the log. It replays to the same
/// state. `None` when there is nothing to empty, or no live view (a deleted one is purged).
pub fn compact_ui_view_events(events: &[UiViewEvent], compacted_at: &str) -> Result<Option<Vec<UiViewEvent>>> {
    let Some(view) = reduce_ui_view(events, &UiViewState::default())?.view else {
        return Ok(None);
    };
    let held: HashSet<i64> = view.revisions.iter().map(|revision| revision.number).collect();
    let purged_at = compacted_at.to_owned();
    Ok(rewritten(events, |event| match &event.payload {
        UiViewEventPayload::ViewCreated(created) if !held.contains(&1) => Some(redacted(
            event,
            UiViewEventViewRedactedViewCreated {
                view_id: created.view_id.clone(),
                owner: created.owner.clone(),
                title: Some(created.title.clone()),
                purged_at: purged_at.clone(),
            },
        )),
        UiViewEventPayload::ViewRevised(revised) if !held.contains(&revised.number) => Some(redacted(
            event,
            UiViewEventViewRedactedViewRevised {
                number: revised.number,
                addresses: revised.addresses.clone(),
                purged_at: purged_at.clone(),
            },
        )),
        _ => None,
    }))
}
