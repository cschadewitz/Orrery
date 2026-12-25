//! The mailbox journal's conformance (#375, the ninth seam, `docs/contracts/store-contracts-v1.md`):
//! what every backend's `Stores.peers` must do.
//!
//! Durability and cross-process ordering are tested where the backend's matrix offers them
//! (`mailbox.durable`, `crossProcess`); a backend without `mailbox.durable` must be refused by
//! `require_durable_mailbox` unless a test allows it.

use std::cell::{Cell, RefCell};
use std::fs;

use futures_util::future::join_all;
use orrery_core::ids::{IdPrefix, keyed_id};
use orrery_core::peers::{
    PeerLimits, PeerScopeState, peer_participant_id, peer_run_scope_id, replay_peer_events, resolve_peer_limits,
};
use orrery_js::{date, json as js};
use orrery_model::{PeerEvent, PeerLimitsInput};
use orrery_store::{
    MAILBOX_JOURNAL_DIR, MailboxAppendOptions, MailboxAppendResult, MailboxDecide, MailboxJournal, WriteGuard,
    mailbox_inbox_id, require_durable_mailbox,
};
use pretty_assertions::assert_eq;

use super::*;

fn scope() -> String {
    peer_run_scope_id("run_MAILBOX")
}

fn other() -> String {
    peer_run_scope_id("run_OTHER")
}

/// The participant of `step`: A sends, B receives.
fn step(step: &str) -> String {
    peer_participant_id(&scope(), &format!("step_{step}"))
}

fn at(seconds: i64) -> String {
    let start = date::parse("2026-12-10T00:00:00.000Z").unwrap();
    date::to_iso_string(start + seconds * 1000)
}

fn opened_json(scope_id: &str) -> Json {
    let run_id = if scope_id == scope() {
        "run_MAILBOX"
    } else {
        "run_OTHER"
    };
    json!({
        "seq": 0,
        "type": "scope.opened",
        "at": at(0),
        "version": 1,
        "scope": { "kind": "run", "scopeId": scope_id, "rootRunId": run_id },
    })
}

fn register_json(participant_id: &str) -> Json {
    json!({
        "seq": 0,
        "type": "participant.registered",
        "at": at(1),
        "participant": {
            "participantId": participant_id,
            "scopeId": scope(),
            "groups": ["team"],
            "binding": {
                "kind": "step", "runId": "run_MAILBOX", "delegationId": participant_id, "nodeId": "n",
            },
            "label": "p",
            "ownerPrincipalId": "owner",
            "generation": 1,
            "attempt": { "stepRunId": participant_id },
            "can": ["discover", "send", "receive"],
            "deliveryMode": "tools",
            "steer": false,
            "inboxTurns": 1,
            "state": "registered",
            "registeredAt": at(0),
        },
    })
}

fn message_id(n: usize) -> String {
    keyed_id(IdPrefix::PeerMessage, &["conformance", &n.to_string()])
}

fn admit(state: &PeerScopeState, n: usize, body: &str) -> PeerEvent {
    // Event time never goes backwards, so a writer deciding later in the journal writes later.
    let t = 10 + state.next_seq;
    typed(json!({
        "seq": 0,
        "type": "message.admitted",
        "at": at(t),
        "envelope": {
            "v": 1,
            "messageId": message_id(n),
            "scopeId": scope(),
            "sender": { "participantId": step("A"), "generation": 1 },
            "recipients": [step("B")],
            "kind": "note",
            "priority": "normal",
            "intent": "inbox",
            "createdAt": at(t),
            "expiresAt": at(3_000 + t),
            "body": body,
            "artifactRefs": [],
            "idempotencyKey": format!("k{n}"),
            "contentHash": "a".repeat(64),
            "provenance": {
                "workflowId": "w", "workflowVersion": "1", "configurationGeneration": "g", "group": "team",
            },
        },
        "deliveries": [{
            "recipient": step("B"),
            "seq": state.next_recipient_seq.get(&step("B")).copied().unwrap_or(0),
        }],
    }))
}

fn admits(n: usize) -> MailboxDecide {
    Rc::new(move |state| Ok(Some(admit(state, n, &format!("hello {n}")))))
}

fn writes(event: Json) -> MailboxDecide {
    let event: PeerEvent = typed(event);
    Rc::new(move |_| Ok(Some(event.clone())))
}

fn opens(scope_id: &str) -> MailboxDecide {
    writes(opened_json(scope_id))
}

fn registers(participant_id: &str) -> MailboxDecide {
    writes(register_json(participant_id))
}

/// One journal event as the file backend stores it: a complete inbox item line, without its newline.
fn item_line(seq: i64, mut body: Json, digest: &str) -> String {
    body["seq"] = json!(seq);
    js::stringify(&json!({
        "type": "inbox.item",
        "v": 1,
        "seq": seq,
        "at": at(9),
        "key": format!("seq:{seq}"),
        "digest": digest,
        "streamSeq": seq,
        "body": body,
    }))
}

fn mailbox(backend: &impl Backend) -> Rc<dyn MailboxJournal> {
    backend.stores().peers.expect("the backend has no mailbox journal")
}

async fn append(journal: &dyn MailboxJournal, scope_id: &str, decide: MailboxDecide) -> Result<MailboxAppendResult> {
    journal.append(scope_id, decide, MailboxAppendOptions::default()).await
}

fn guarded(guard: impl Fn() -> Result<()> + 'static) -> MailboxAppendOptions {
    let guard: WriteGuard = Rc::new(guard);
    MailboxAppendOptions {
        limits: None,
        guard: Some(guard),
    }
}

fn lost() -> Result<()> {
    Err(OrreryError::new(ErrorCode::LeaseNotFound, "lost the run lease"))
}

async fn seeded(journal: &dyn MailboxJournal) {
    for decide in [opens(&scope()), registers(&step("A")), registers(&step("B"))] {
        append(journal, &scope(), decide).await.unwrap();
    }
}

fn seqs(events: &[Rc<PeerEvent>]) -> Vec<i64> {
    events.iter().map(|event| event.seq()).collect()
}

async fn count(journal: &dyn MailboxJournal, scope_id: &str) -> usize {
    journal.read(scope_id).await.unwrap().len()
}

/// The state is what the events replay to.
async fn replays(journal: &dyn MailboxJournal) -> PeerScopeState {
    let events = journal.read(&scope()).await.unwrap();
    let state = replay_peer_events(events.iter().map(Rc::as_ref), &PeerScopeState::default()).unwrap();
    assert_eq!(*journal.state(&scope()).await.unwrap(), state);
    state
}

async fn participants(journal: &dyn MailboxJournal) -> Vec<String> {
    let state = journal.state(&scope()).await.unwrap();
    sorted(state.participants.keys().cloned().collect())
}

/// The journal's log, for a backend that keeps one durably on disk.
fn log_of<B: Backend>(backend: &B, scope_id: &str) -> Option<String> {
    if !offers::<B>(StoreCapability::MailboxDurable) {
        return None;
    }
    let name = mailbox_inbox_id(scope_id);
    Some(format!("{}/{MAILBOX_JOURNAL_DIR}/{name}.jsonl", backend.dir()?))
}

fn add(file: &str, text: &str) {
    let before = fs::read_to_string(file).unwrap();
    fs::write(file, before + text).unwrap();
}

pub async fn says_whether_it_is_durable_as_its_matrix_does_and_the_production_gate_follows_it<B: Backend>() {
    let backend = B::create();
    let mut stores = backend.stores();
    let durable = offers::<B>(StoreCapability::MailboxDurable);
    let own = stores.peers.clone().unwrap();
    assert_eq!(own.durable(), durable);
    let gate = require_durable_mailbox(&stores, false);
    if durable {
        assert!(Rc::ptr_eq(&gate.unwrap(), &own));
    } else {
        let error = refused(gate.map(|_| ()), ErrorCode::PeerUnavailable);
        assert_eq!(error.detail("capability"), Some(&json!("mailbox.durable")));
        assert!(Rc::ptr_eq(&require_durable_mailbox(&stores, true).unwrap(), &own));
    }
    stores.peers = None;
    let none = require_durable_mailbox(&stores, true);
    refused(none.map(|_| ()), ErrorCode::PeerUnavailable);
}

pub async fn appends_at_the_gap_free_seq_the_decision_saw_and_reads_back_exactly_what_it_wrote<B: Backend>() {
    let backend = B::create();
    let journal = mailbox(&backend);
    assert_eq!(journal.read(&scope()).await.unwrap(), []);
    assert_eq!(journal.state(&scope()).await.unwrap().next_seq, 0);
    seeded(&*journal).await;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let saw = seen.clone();
    let decide: MailboxDecide = Rc::new(move |state| {
        saw.borrow_mut().push(state.next_seq);
        admits(1)(state)
    });
    let written = append(&*journal, &scope(), decide).await.unwrap();
    assert_eq!(*seen.borrow(), [3]);
    assert_eq!(written.event.unwrap().seq(), 3);
    assert!(written.state.messages.contains_key(&message_id(1)));
    assert_eq!(seqs(&journal.read(&scope()).await.unwrap()), [0, 1, 2, 3]);
    replays(&*journal).await;
    assert_eq!(journal.list().await.unwrap(), [scope()]);
}

pub async fn writes_nothing_when_the_decision_is_nothing_or_the_reducer_refuses<B: Backend>() {
    let backend = B::create();
    let journal = mailbox(&backend);
    seeded(&*journal).await;
    let none = append(&*journal, &scope(), Rc::new(|_| Ok(None))).await.unwrap();
    assert_eq!(none.event, None);
    let again = append(&*journal, &scope(), registers(&step("A"))).await;
    refused(again, ErrorCode::PeerInvalid);
    let small = PeerLimitsInput {
        max_body_bytes: Some(8),
        ..PeerLimitsInput::default()
    };
    let limits: PeerLimits = resolve_peer_limits(Some(&small), None);
    let options = MailboxAppendOptions {
        limits: Some(limits),
        guard: None,
    };
    let long: MailboxDecide = Rc::new(|state| Ok(Some(admit(state, 1, &"x".repeat(40)))));
    let error = refused(journal.append(&scope(), long, options).await, ErrorCode::PeerLimit);
    assert_eq!(error.detail("limit"), Some(&json!("maxBodyBytes")));
    let refused_first = journal.append(&scope(), registers(&step("B")), guarded(lost)).await;
    refused(refused_first, ErrorCode::PeerInvalid);
    // A guard that fails on a valid event refuses it, and nothing is written.
    let guarded = journal.append(&scope(), admits(1), guarded(lost)).await;
    refused(guarded, ErrorCode::LeaseNotFound);
    assert_eq!(count(&*journal, &scope()).await, 3);
}

pub async fn keeps_scopes_apart<B: Backend>() {
    let backend = B::create();
    let journal = mailbox(&backend);
    seeded(&*journal).await;
    append(&*journal, &other(), opens(&other())).await.unwrap();
    assert_eq!(count(&*journal, &other()).await, 1);
    assert_eq!(count(&*journal, &scope()).await, 3);
    assert_eq!(sorted(journal.list().await.unwrap()), sorted(vec![scope(), other()]));
}

pub async fn orders_concurrent_writers_each_decision_is_made_against_the_state_it_is_written_after<B: Backend>() {
    let backend = B::create();
    let journal = mailbox(&backend);
    seeded(&*journal).await;
    // Two handles stand in for two processes on a cross-process backend.
    let writers = [journal.clone(), mailbox(&backend)];
    let scope_id = scope();
    let appends = (0..12).map(|i| append(&*writers[i % 2], &scope_id, admits(i + 1)));
    all(join_all(appends).await);
    assert_eq!(
        seqs(&journal.read(&scope_id).await.unwrap()),
        (0..15).collect::<Vec<_>>()
    );
    let state = replays(&*journal).await;
    assert_eq!(state.admitted_count, 12);
    assert_eq!(state.next_recipient_seq[&step("B")], 12);
}

pub async fn survives_a_reopen_a_new_handle_reads_what_an_acknowledged_append_wrote<B: Backend>() {
    let backend = B::create();
    let Some(file) = log_of(&backend, &scope()) else { return };
    let journal = mailbox(&backend);
    seeded(&*journal).await;
    append(&*journal, &scope(), admits(1)).await.unwrap();
    let reopened = mailbox(&backend);
    assert_eq!(
        reopened.read(&scope()).await.unwrap(),
        journal.read(&scope()).await.unwrap()
    );
    assert_eq!(
        reopened.state(&scope()).await.unwrap(),
        journal.state(&scope()).await.unwrap()
    );
    assert_eq!(fs::read_to_string(file).unwrap().trim().split('\n').count(), 4);
}

pub async fn binds_a_journal_to_the_scope_it_is_stored_under<B: Backend>() {
    let backend = B::create();
    let journal = mailbox(&backend);
    // A first append that opens another scope is refused and leaves no journal.
    let elsewhere = append(&*journal, &scope(), opens(&other())).await;
    refused(elsewhere, ErrorCode::PeerInvalid);
    assert_eq!(count(&*journal, &scope()).await, 0);
    assert_eq!(journal.list().await.unwrap(), Vec::<String>::new());
    seeded(&*journal).await;
    let state = journal.state(&scope()).await.unwrap();
    assert_eq!(state.scope.as_ref().unwrap().scope_id(), scope());
}

pub async fn refuses_what_is_not_a_scope_id_and_one_scopes_other_spelling<B: Backend>() {
    let backend = B::create();
    let journal = mailbox(&backend);
    let lower = scope().to_lowercase();
    for id in ["not-a-scope", &lower] {
        refused(append(&*journal, id, opens(&scope())).await, ErrorCode::PeerInvalid);
    }
    refused(journal.read(&lower).await, ErrorCode::PeerInvalid);
    refused(journal.state("psc_x").await, ErrorCode::PeerInvalid);
    assert_eq!(journal.list().await.unwrap(), Vec::<String>::new());
}

/// The TypeScript proposes an event without its fields, which a typed event always has: this one has a
/// generation that is not one.
pub async fn refuses_a_malformed_proposal_and_a_record_too_large_as_itself_not_as_a_limit<B: Backend>() {
    let backend = B::create();
    let journal = mailbox(&backend);
    seeded(&*journal).await;
    let mut malformed = register_json(&step("C"));
    malformed["participant"]["generation"] = json!(0);
    let error = append(&*journal, &scope(), writes(malformed)).await;
    let error = refused(error, ErrorCode::PeerInvalid);
    assert!(error.detail("issues").is_some_and(Json::is_array), "{error:?}");
    // Within the default maxBodyBytes, but six bytes of JSON per character.
    let escaped: MailboxDecide = Rc::new(|state| Ok(Some(admit(state, 1, &"\u{1}".repeat(16_320)))));
    let error = refused(append(&*journal, &scope(), escaped).await, ErrorCode::PeerLimit);
    let details = json!({ "reason": "record-too-large", "scopeId": scope() });
    assert_eq!(error.details(), details.as_object());
    assert_eq!(count(&*journal, &scope()).await, 3);
}

/// A caller cannot change the state itself, only a copy of it.
pub async fn hands_out_a_state_no_caller_can_change_so_later_decisions_see_only_the_journal<B: Backend>() {
    let backend = B::create();
    let journal = mailbox(&backend);
    append(&*journal, &scope(), opens(&scope())).await.unwrap();
    append(&*journal, &scope(), registers(&step("A"))).await.unwrap();
    let mut state = PeerScopeState::clone(&*journal.state(&scope()).await.unwrap());
    std::sync::Arc::make_mut(&mut state.participants).clear();
    let written = append(&*journal, &scope(), registers(&step("B"))).await.unwrap();
    assert_eq!(written.event.unwrap().seq(), 2);
    assert_eq!(count(&*journal, &scope()).await, 3);
    replays(&*journal).await;
    assert_eq!(participants(&*journal).await, sorted(vec![step("A"), step("B")]));
}

pub async fn fails_every_read_not_only_state_on_a_log_that_does_not_replay_or_names_another_scope<B: Backend>() {
    let backend = B::create();
    let Some(file) = log_of(&backend, &scope()) else { return };
    seeded(&*mailbox(&backend)).await;
    let invalid = async |scope_id: &str| {
        refused(mailbox(&backend).read(scope_id).await, ErrorCode::PeerInvalid);
        refused(mailbox(&backend).state(scope_id).await, ErrorCode::PeerInvalid);
    };
    add(&file, &(item_line(3, register_json(&step("A")), "d3") + "\n"));
    invalid(&scope()).await;
    // A journal stored under one scope that opened another is not returned as the first.
    let elsewhere = log_of(&backend, &other()).unwrap();
    fs::write(&elsewhere, item_line(0, opened_json(&scope()), "d0") + "\n").unwrap();
    invalid(&other()).await;
    // A record that is not a journal item fails closed too.
    let cursor = json!({ "type": "inbox.cursor", "v": 1, "seq": 1, "at": at(9), "consumer": "c", "after": 0 });
    let opened = item_line(0, opened_json(&other()), "d0");
    fs::write(&elsewhere, format!("{opened}\n{}\n", js::stringify(&cursor))).unwrap();
    invalid(&other()).await;
}

pub async fn binds_its_cache_to_the_log_it_folded_not_only_to_its_length<B: Backend>() {
    let backend = B::create();
    let Some(file) = log_of(&backend, &scope()) else { return };
    let journal = mailbox(&backend);
    seeded(&*journal).await;
    assert_eq!(participants(&*journal).await.len(), 2);
    // The log is replaced by another, longer one (a restore): the same handle folds it afresh.
    let events = [
        opened_json(&scope()),
        register_json(&step("C")),
        register_json(&step("D")),
        register_json(&step("A")),
    ];
    let lines = (0..)
        .zip(events)
        .map(|(seq, event)| item_line(seq, event, &format!("r{seq}")) + "\n");
    fs::write(file, lines.collect::<String>()).unwrap();
    assert_eq!(
        participants(&*journal).await,
        sorted(["A", "C", "D"].map(step).to_vec())
    );
    replays(&*journal).await;
}

pub async fn never_makes_another_writers_unterminated_event_reader_visible_from_a_refused_write<B: Backend>() {
    let backend = B::create();
    let Some(file) = log_of(&backend, &scope()) else { return };
    seeded(&*mailbox(&backend)).await;
    // A writer crashed after writing its whole event but before the newline.
    add(&file, &item_line(3, register_json(&step("C")), "crashed"));
    let before = fs::read(&file).unwrap();
    let unchanged = async || {
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(count(&*mailbox(&backend), &scope()).await, 3);
        assert!(!participants(&*mailbox(&backend)).await.contains(&step("C")));
    };
    unchanged().await;
    // A guard that counts its calls, and refuses from one of them on.
    let counting = |refuse_at: Option<i64>| {
        let calls = Rc::new(Cell::new(0));
        let counted = calls.clone();
        let options = guarded(move || {
            counted.set(counted.get() + 1);
            if refuse_at.is_some_and(|at| counted.get() >= at) {
                lost()
            } else {
                Ok(())
            }
        });
        (calls, options)
    };
    // A guard that refuses before the journal is touched, under the lock on the append, or under the
    // lock on the settle that would commit the tail: each changes no byte.
    for refuse_at in [1, 2, 3] {
        let (calls, options) = counting(Some(refuse_at));
        let write = mailbox(&backend).append(&scope(), admits(1), options).await;
        refused(write, ErrorCode::LeaseNotFound);
        assert_eq!(calls.get(), refuse_at);
        unchanged().await;
    }
    // The next writer whose guard passes settles it (its outcome was unknown, not refused), decides
    // again against it, and its own event follows.
    let (calls, options) = counting(None);
    let written = mailbox(&backend).append(&scope(), admits(1), options).await.unwrap();
    assert_eq!(written.event.unwrap().seq(), 4);
    // Before the journal and under the lock on the refused append, on the settle, then both again for
    // the append that wrote.
    assert_eq!(calls.get(), 5);
    assert!(participants(&*mailbox(&backend)).await.contains(&step("C")));
    assert!(fs::read_to_string(&file).unwrap().ends_with("}\n"));
}

pub async fn ignores_a_torn_last_line_and_fails_a_read_on_a_log_that_does_not_replay<B: Backend>() {
    let backend = B::create();
    let Some(file) = log_of(&backend, &scope()) else { return };
    seeded(&*mailbox(&backend)).await;
    add(&file, r#"{"type":"inbox.item","seq":3"#);
    assert_eq!(count(&*mailbox(&backend), &scope()).await, 3);
    // A write refused under the lock leaves even the torn line in place.
    let before = fs::read(&file).unwrap();
    let calls = Cell::new(0);
    let refuses_second = guarded(move || {
        calls.set(calls.get() + 1);
        if calls.get() >= 2 { lost() } else { Ok(()) }
    });
    let write = mailbox(&backend).append(&scope(), admits(1), refuses_second).await;
    refused(write, ErrorCode::LeaseNotFound);
    assert_eq!(fs::read(&file).unwrap(), before);
    // The next append settles the torn line and writes at seq 3.
    let written = append(&*mailbox(&backend), &scope(), admits(1)).await.unwrap();
    assert_eq!(written.event.unwrap().seq(), 3);
    let mut without_version: Json = js::parse(&item_line(4, register_json(&step("A")), "x")).unwrap();
    without_version.as_object_mut().unwrap().shift_remove("v");
    add(&file, &(js::stringify(&without_version) + "\n"));
    mailbox(&backend).state(&scope()).await.unwrap_err();
    mailbox(&backend).read(&scope()).await.unwrap_err();
}
