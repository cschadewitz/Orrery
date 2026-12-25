//! The view journal's fold against the TypeScript (rust/vectors/ui/journal.rec.mjs): what
//! packages/core/test/ui-view-reduce.test.ts gives it, and that file's tests of the two quotas and
//! the two rewrites, whose journals are too long for a vector.

use std::sync::Arc;

use orrery_base::{Json, Result, json};
use orrery_core::ui_view::*;
use orrery_js::json::{MAX_DEPTH, to_value};
use orrery_model::*;
use orrery_vectors::{Answer, Case, load};
use pretty_assertions::assert_eq;

use super::captured::{arg, error, need, optional};

fn state_json(state: &UiViewState) -> Json {
    let mut out = json!({ "nextSeq": state.next_seq, "hollow": state.hollow });
    if let Some(view) = &state.view {
        out["view"] = to_value(&**view);
    }
    if let Some(purged) = &state.purged {
        out["purged"] = json!({ "id": purged.id, "owner": purged.owner, "createdAt": purged.created_at });
    }
    if let Some(deleted) = &state.deleted {
        out["deleted"] = json!({
            "id": deleted.id, "owner": deleted.owner, "createdAt": deleted.created_at,
            "deletedAt": deleted.deleted_at, "deletedBy": to_value(&deleted.deleted_by),
        });
        if let Some(reason) = deleted.reason {
            out["deleted"]["reason"] = json!(reason.as_str());
        }
    }
    out
}

fn state_from(state: Json) -> UiViewState {
    let text = |from: &Json, key: &str| from[key].as_str().unwrap().to_owned();
    UiViewState {
        next_seq: state["nextSeq"].as_i64().unwrap(),
        view: (state.get("view")).map(|view| Arc::new(serde_json::from_value(view.clone()).unwrap())),
        hollow: serde_json::from_value(state["hollow"].clone()).unwrap(),
        purged: state.get("purged").map(|purged| UiViewPlaceholder {
            id: text(purged, "id"),
            owner: text(purged, "owner"),
            created_at: text(purged, "createdAt"),
        }),
        deleted: state.get("deleted").map(|deleted| UiViewTombstone {
            id: text(deleted, "id"),
            owner: text(deleted, "owner"),
            created_at: text(deleted, "createdAt"),
            deleted_at: text(deleted, "deletedAt"),
            deleted_by: serde_json::from_value(deleted["deletedBy"].clone()).unwrap(),
            reason: (deleted.get("reason")).map(|reason| serde_json::from_value(reason.clone()).unwrap()),
        }),
    }
}

fn folded(result: Result<UiViewState>) -> Answer {
    match result {
        Ok(state) => Answer::json(&state_json(&state)),
        Err(e) => error(&e),
    }
}

fn rewritten(result: Result<Option<Vec<UiViewEvent>>>) -> Answer {
    match result {
        Ok(events) => optional(events),
        Err(e) => error(&e),
    }
}

#[test]
fn folds_every_journal_the_typescript_tests_fold() {
    load("ui/journal.reduce").check_values(|case| {
        let events: Vec<UiViewEvent> = need(case, 0);
        let state = arg(case, 1).map(state_from).unwrap_or_default();
        folded(reduce_ui_view(&events, &state))
    });
    load("ui/journal.apply").check_values(|case| {
        let state = state_from(need(case, 0));
        let before = state.clone();
        let answer = folded(apply_ui_view_event(&state, &need(case, 1)));
        assert_eq!(state, before, "{}: the state it was given changed", case.name);
        answer
    });
}

#[test]
fn rewrites_journals_as_the_typescript_does() {
    load("ui/journal.purge").check(|case| {
        rewritten(purge_ui_view_events(
            &need::<Vec<UiViewEvent>>(case, 0),
            &need::<String>(case, 1),
        ))
    });
    load("ui/journal.compact").check(|case| {
        rewritten(compact_ui_view_events(
            &need::<Vec<UiViewEvent>>(case, 0),
            &need::<String>(case, 1),
        ))
    });
}

#[test]
fn seals_and_checks_specs_as_the_typescript_does() {
    // A value that is not JSON at all (a date, an `undefined`) has no Rust form.
    let unless_json = |case: &Case| case.input.contains(r#"{"$":"#).then(|| case.answer.clone());
    load("ui/journal.canonical").check(|case| {
        unless_json(case).unwrap_or_else(|| match canonical_ui_spec(&need(case, 0)) {
            Ok(text) => Answer::json(&text),
            Err(e) => error(&e),
        })
    });
    load("ui/journal.seal").check(|case| {
        unless_json(case).unwrap_or_else(|| match seal_ui_spec(&need(case, 0)) {
            Ok(sealed) => Answer::json(&json!({ "spec": sealed.spec, "digest": sealed.digest })),
            Err(e) => error(&e),
        })
    });
    load("ui/journal.check").check(|case| {
        let text: String = need(case, 0);
        let problem = check_ui_spec(&text, &need::<String>(case, 1));
        let mut problem =
            problem.map(|problem| json!({ "reason": problem.reason.as_str(), "message": problem.message }));
        // Nesting past the parser's own depth is a syntax error here: refused too, in other words.
        if let Some(problem) = problem
            .as_mut()
            .filter(|_| text.starts_with(&"[".repeat(MAX_DEPTH + 1)))
        {
            assert_eq!(problem["message"], "the spec is not JSON");
            problem["message"] = json!("a spec is a JSON object");
        }
        optional(problem)
    });
}

const VIEW: &str = "view_01JEXAMP1E0000000000000000";

fn casey() -> UiViewAuthor {
    UiViewAuthorPerson::new("casey".into()).into()
}

fn agent() -> UiViewAuthor {
    UiViewAuthorAgent::new("casey".into()).into()
}

fn spec(title: &str) -> SealedUiSpec {
    seal_ui_spec(&json!({ "title": title, "root": { "id": "root", "kind": "stack" } })).unwrap()
}

/// Builds a journal the way the store does: each event checked against the state it follows.
struct Journal {
    events: Vec<UiViewEvent>,
    state: UiViewState,
}

impl Journal {
    fn new() -> Self {
        let mut journal = Journal {
            events: Vec::new(),
            state: UiViewState::default(),
        };
        let SealedUiSpec { spec, digest } = spec("Active work");
        let created = UiViewEventViewCreated::new(VIEW.into(), "casey".into(), "Active work".into(), spec, digest);
        journal.add(agent(), created).unwrap();
        journal
    }

    fn add(&mut self, author: UiViewAuthor, payload: impl Into<UiViewEventPayload>) -> Result<String> {
        let seq = self.events.len() as i64;
        let at = orrery_base::iso_from_ms(1_796_860_800_000 + seq * 1_000);
        let event = UiViewEventInput::new(author, payload).into_event(format!("vev_{seq:04}"), seq, at);
        self.state = apply_ui_view_event(&self.state, &event)?;
        let id = event.id.clone();
        self.events.push(event);
        Ok(id)
    }

    fn revise(&mut self, addresses: Vec<String>) {
        let number = self.view().latest_revision + 1;
        let SealedUiSpec { spec, digest } = spec(&format!("Revision {number}"));
        let addresses = Some(addresses).filter(|addresses| !addresses.is_empty());
        let revised = UiViewEventViewRevised {
            addresses,
            ..UiViewEventViewRevised::new(number, spec, digest)
        };
        self.add(agent(), revised).unwrap();
    }

    fn activate(&mut self, revision: i64) -> Result<String> {
        self.add(casey(), UiViewEventViewActivated { revision })
    }

    fn comment(&mut self, revision: i64, text: &str) -> Result<String> {
        self.add(casey(), UiViewEventViewFeedbackAdded::new(revision, text.into()))
    }

    fn view(&self) -> &UiView {
        self.state.view.as_ref().unwrap()
    }

    fn numbers(&self) -> Vec<i64> {
        self.view().revisions.iter().map(|revision| revision.number).collect()
    }
}

fn replayed(events: &[UiViewEvent]) -> UiViewState {
    reduce_ui_view(events, &UiViewState::default()).unwrap()
}

#[test]
fn a_comment_past_the_quota_waits_for_a_resolved_one_to_make_room() {
    let mut journal = Journal::new();
    let ids: Vec<String> = (0..UI_VIEW_LIMITS.feedback)
        .map(|i| journal.comment(1, &format!("comment {i}")).unwrap())
        .collect();
    let refused = journal.comment(1, "one more").unwrap_err();
    assert_eq!(ui_view_refusal(&refused), Some(UiViewRefusal::Quota));
    let resolved = UiViewEventViewFeedbackResolved {
        feedback_id: ids[3].clone(),
    };
    journal.add(casey(), resolved).unwrap();
    let added = journal.comment(1, "one more").unwrap();
    let feedback = &journal.view().feedback;
    assert_eq!(feedback.len() as i64, UI_VIEW_LIMITS.feedback);
    assert!(feedback.iter().all(|item| item.id != ids[3]));
    assert_eq!(feedback.last().unwrap().id, added);
    assert_eq!(open_ui_view_feedback(journal.view()).len(), feedback.len());
    assert_eq!(replayed(&journal.events), journal.state);
}

#[test]
fn the_revision_quota_drops_the_oldest_that_is_neither_current_nor_the_latest() {
    let mut journal = Journal::new();
    for _ in 2..=UI_VIEW_LIMITS.revisions {
        journal.revise(Vec::new());
    }
    assert_eq!(journal.numbers().len() as i64, UI_VIEW_LIMITS.revisions);
    // Revision 1 is current, so the next one past the quota drops revision 2.
    journal.revise(Vec::new());
    let numbers = journal.numbers();
    assert_eq!(numbers.len() as i64, UI_VIEW_LIMITS.revisions);
    assert_eq!(numbers[..3], [1, 3, 4]);
    assert_eq!(*numbers.last().unwrap(), UI_VIEW_LIMITS.revisions + 1);
    // Once another revision is current, revision 1 is the oldest and goes next.
    journal.activate(10).unwrap();
    journal.revise(Vec::new());
    assert_eq!(journal.numbers()[..2], [3, 4]);
    journal.revise(Vec::new());
    journal.revise(Vec::new());
    assert_eq!(journal.numbers()[0], 5);
    assert!(ui_view_revision(journal.view(), 10).is_some());
    assert_eq!(journal.view().current_revision, 10);
    let refused = journal.activate(2).unwrap_err();
    assert_eq!(ui_view_refusal(&refused), Some(UiViewRefusal::RevisionMissing));
    assert_eq!(replayed(&journal.events), journal.state);
}

#[test]
fn compaction_empties_exactly_the_dropped_revisions_and_replays_to_the_same_view() {
    let mut journal = Journal::new();
    let comment = journal.comment(1, "Needs a table.").unwrap();
    journal.revise(vec![comment]);
    journal.activate(2).unwrap();
    journal.comment(2, "Better.").unwrap();
    for _ in 0..UI_VIEW_LIMITS.revisions + 5 {
        journal.revise(Vec::new());
    }
    let latest = journal.view().latest_revision;
    journal.activate(latest).unwrap();
    for _ in 0..3 {
        journal.revise(Vec::new());
    }
    assert!(!journal.numbers().contains(&1) && !journal.numbers().contains(&2));

    let compacted = compact_ui_view_events(&journal.events, "2026-12-11T00:00:00.000Z")
        .unwrap()
        .unwrap();
    assert_eq!(replayed(&compacted), journal.state);
    assert!(journal.state.hollow.is_empty());
    let whole = compacted.iter().filter(|event| {
        let kind = event.event_type();
        matches!(kind, UiViewEventType::ViewCreated | UiViewEventType::ViewRevised)
    });
    assert_eq!(whole.count() as i64, UI_VIEW_LIMITS.revisions);
    match &compacted[0].payload {
        UiViewEventPayload::ViewRedacted(UiViewEventViewRedacted::ViewCreated(created)) => {
            assert_eq!(created.title.as_deref(), Some("Active work"));
        }
        other => panic!("{other:?}"),
    }
    let text = |events: &[UiViewEvent]| to_value(events).to_string();
    let quoted = |title: &str| orrery_js::json::quote(&spec(title).spec);
    assert!(!text(&compacted).contains(&quoted("Revision 2")));
    assert!(text(&compacted).contains(&quoted("Revision 20")));

    // Mid-replay the compacted revisions are hollow: counted, current when they were, never whole.
    let early = replayed(&compacted[..4]);
    assert_eq!(early.hollow, [1, 2]);
    let view = early.view.unwrap();
    assert_eq!(
        (view.current_revision, view.latest_revision, view.revisions.len()),
        (2, 2, 0)
    );
    assert_eq!(view.feedback[0].addressed_in, Some(2));

    // Compacting again finds nothing; a compacted journal still purges once the view is deleted.
    assert_eq!(
        compact_ui_view_events(&compacted, "2026-12-12T00:00:00.000Z").unwrap(),
        None
    );
    let mut deleted = Journal {
        state: replayed(&compacted),
        events: compacted,
    };
    deleted.add(casey(), UiViewEventViewDeleted::default()).unwrap();
    let purged = purge_ui_view_events(&deleted.events, "2026-12-13T00:00:00.000Z")
        .unwrap()
        .unwrap();
    assert_eq!(replayed(&purged), deleted.state);
    for secret in ["Active work", "Needs a table."] {
        assert!(!text(&purged).contains(secret));
    }
}
