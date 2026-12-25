//! The coordinator thread journal on disk (incubating flag `coordinator`, ADR 0014).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_base::{ErrorCode, FakeClock, Json, LocalBoxFuture, Result, json};
use orrery_core::coordinator::{CoordinatorThreadState, reduce_coordinator_thread};
use orrery_model::features::only_features;
use orrery_model::{CoordinatorEvent, CoordinatorEventInput, CoordinatorEventPayload};
use orrery_schema::Parse;
use orrery_store::{
    BuildEvent, COORDINATOR_JOURNAL_DIR, CoordinatorDurableAppend, CoordinatorJournal, CoordinatorJournalOptions,
    CoordinatorLog, InMemoryCoordinatorJournal, JournalOver, JsonlCoordinatorJournal, JsonlCoordinatorLog, MatchEvent,
    TransformEvents, coordinator_action_key,
};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, names_in, read, typed};

const THREAD: &str = "thr_01JF0000000000000000000000";
const OTHER: &str = "thr_01JF0000000000000000000001";
const DIGEST: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const FAR: &str = "2099-01-01T00:00:00.000Z";

/// The options with the `coordinator` flag on, or no flag at all.
fn flags(on: bool) -> CoordinatorJournalOptions {
    CoordinatorJournalOptions {
        env: Some(Rc::new(move |name| {
            (on && name == "ORRERY_EXPERIMENTAL").then(|| "coordinator".to_owned())
        })),
        ..Default::default()
    }
}

fn on_disk(dir: &TempDir) -> JsonlCoordinatorJournal {
    JsonlCoordinatorJournal::on_disk(dir.path(), flags(true))
}

/// The journal on disk and the one in memory: what both must do.
async fn on_both(check: impl AsyncFn(&dyn CoordinatorJournal)) {
    let dir = TempDir::new();
    check(&on_disk(&dir)).await;
    check(&InMemoryCoordinatorJournal::in_memory(flags(true))).await;
}

fn input(kind: &str, origin: Json, payload: Json) -> CoordinatorEventInput {
    typed(json!({ "type": kind, "origin": origin, "payload": payload }))
}

fn casey() -> Json {
    json!({ "kind": "person", "principal": "casey" })
}

fn daemon() -> Json {
    json!({ "kind": "daemon" })
}

fn agent() -> Json {
    json!({ "kind": "agent", "sessionId": "ses_1" })
}

fn opened(thread_id: &str) -> CoordinatorEventInput {
    input(
        "thread.opened",
        casey(),
        json!({ "threadId": thread_id, "owner": "casey", "title": "Nightly" }),
    )
}

fn said(text: &str) -> CoordinatorEventInput {
    input("message.user", casey(), json!({ "text": text }))
}

fn started(turn_id: &str) -> CoordinatorEventInput {
    input(
        "turn.started",
        daemon(),
        json!({ "turnId": turn_id, "cause": "message", "sessionId": "ses_1" }),
    )
}

fn finished(turn_id: &str) -> CoordinatorEventInput {
    input(
        "turn.finished",
        daemon(),
        json!({ "turnId": turn_id, "outcome": "completed" }),
    )
}

fn closed() -> CoordinatorEventInput {
    input("thread.closed", casey(), json!({}))
}

fn called(call_id: &str, tool: &str) -> CoordinatorEventInput {
    input(
        "tool.called",
        agent(),
        json!({ "turnId": "turn_1", "callId": call_id, "tool": tool, "argsDigest": DIGEST, "refs": [] }),
    )
}

async fn append_all(journal: &dyn CoordinatorJournal, inputs: impl IntoIterator<Item = CoordinatorEventInput>) {
    for input in inputs {
        journal.append(THREAD, input).await.unwrap();
    }
}

async fn converse(journal: &dyn CoordinatorJournal) {
    append_all(
        journal,
        [
            opened(THREAD),
            said("What failed overnight?"),
            started("turn_1"),
            called("call_1", "list_runs"),
            input(
                "tool.result",
                daemon(),
                json!({ "callId": "call_1", "outcome": "ok", "resultDigest": DIGEST, "refs": ["run_7"] }),
            ),
            input(
                "message.agent",
                agent(),
                json!({ "turnId": "turn_1", "text": "run_7 failed at the build step." }),
            ),
            finished("turn_1"),
        ],
    )
    .await;
}

fn replayed(events: &[CoordinatorEvent]) -> CoordinatorThreadState {
    reduce_coordinator_thread(events, CoordinatorThreadState::default()).unwrap()
}

fn seqs(events: &[CoordinatorEvent]) -> Vec<i64> {
    events.iter().map(|event| event.seq).collect()
}

fn types(events: &[CoordinatorEvent]) -> Vec<&'static str> {
    events.iter().map(|event| event.event_type().as_str()).collect()
}

async fn texts(journal: &dyn CoordinatorJournal) -> Vec<String> {
    let thread = journal.state(THREAD).await.unwrap().thread.unwrap();
    thread.messages.into_iter().map(|message| message.text).collect()
}

async fn refused<T>(call: impl Future<Output = Result<T>>, code: ErrorCode) {
    assert_code(call.await, code);
}

#[tokio::test(flavor = "local")]
async fn checks_every_append_against_the_thread_and_writes_nothing_it_refuses() {
    on_both(async |journal| {
        converse(journal).await;
        let redacted = json!({ "was": "message.user", "purgedAt": "2026-12-10T00:00:00.000Z" });
        for (thread_id, input) in [
            (THREAD, finished("turn_1")),
            (
                THREAD,
                input(
                    "message.user",
                    json!({ "kind": "person", "principal": "tyler" }),
                    json!({ "text": "x" }),
                ),
            ),
            (THREAD, opened(OTHER)),
            (OTHER, said("no thread yet")),
            ("../thr_x", opened(THREAD)),
            // A record only a purge writes is never appended.
            (THREAD, input("thread.redacted", daemon(), redacted)),
        ] {
            refused(journal.append(thread_id, input), ErrorCode::CoordinatorInvalid).await;
        }
        assert_eq!(seqs(&journal.read(THREAD).await.unwrap()), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(journal.list().await.unwrap(), [THREAD]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn replays_to_the_state_it_had() {
    on_both(async |journal| {
        converse(journal).await;
        assert_eq!(
            texts(journal).await,
            ["What failed overnight?", "run_7 failed at the build step."]
        );
        let state = journal.state(THREAD).await.unwrap();
        assert_eq!(replayed(&journal.read(THREAD).await.unwrap()), state);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn purges_a_closed_thread_to_its_id_and_owner_and_leaves_an_open_one_alone() {
    on_both(async |journal| {
        converse(journal).await;
        refused(journal.purge(THREAD), ErrorCode::CoordinatorInvalid).await;
        refused(journal.purge(OTHER), ErrorCode::CoordinatorInvalid).await;
        journal.append(THREAD, closed()).await.unwrap();
        let before = journal.read(THREAD).await.unwrap();
        assert_eq!(journal.purge(THREAD).await.unwrap(), before.len());
        let after = journal.read(THREAD).await.unwrap();
        let places = |events: &[CoordinatorEvent]| -> Vec<_> {
            events
                .iter()
                .map(|event| (event.id.clone(), event.seq, event.at.clone()))
                .collect()
        };
        assert_eq!(places(&after), places(&before));
        let text = orrery_js::json::stringify(&orrery_js::json::to_value(&after));
        for content in ["overnight", "run_7", "list_runs", "Nightly", "sha256"] {
            assert!(!text.contains(content), "{content} is still in {text}");
        }
        let thread = journal.state(THREAD).await.unwrap().thread.unwrap();
        assert_eq!((thread.id.as_str(), thread.owner.as_str()), (THREAD, "casey"));
        assert_eq!(thread.status.as_str(), "closed");
        assert_eq!(thread.messages, []);
        assert!(thread.purged_at.is_some());
        assert_eq!(journal.purge(THREAD).await.unwrap(), 0);
        refused(journal.append(THREAD, said("again")), ErrorCode::CoordinatorInvalid).await;
    })
    .await;
}

/// A call that waits on an action, ready for the action's records.
async fn gated(journal: &dyn CoordinatorJournal) {
    append_all(
        journal,
        [
            opened(THREAD),
            said("cancel run_7"),
            started("turn_1"),
            called("call_1", "cancel_run"),
        ],
    )
    .await;
}

fn proposal() -> CoordinatorEventInput {
    input(
        "action.proposed",
        daemon(),
        json!({
            "actionId": "act_1",
            "callId": "call_1",
            "tool": "cancel_run",
            "effect": "mutate",
            "argsDigest": DIGEST,
            "args": { "runId": "run_7" },
            "expiresAt": FAR,
        }),
    )
}

fn approval() -> CoordinatorEventInput {
    input(
        "action.decided",
        casey(),
        json!({ "actionId": "act_1", "decision": "approved", "executeBy": FAR, "argsDigest": DIGEST }),
    )
}

#[tokio::test(flavor = "local")]
async fn writes_an_action_record_once_per_key_and_answers_a_repeat_with_the_record_already_there() {
    on_both(async |journal| {
        gated(journal).await;
        let first = journal.append_durable(THREAD, proposal()).await.unwrap();
        assert!(first.fresh);
        let again = journal.append_durable(THREAD, proposal()).await.unwrap();
        assert_eq!(
            again,
            CoordinatorDurableAppend {
                event: first.event,
                fresh: false
            }
        );
        assert!(journal.append_durable(THREAD, approval()).await.unwrap().fresh);
        let start = input(
            "action.started",
            daemon(),
            json!({ "actionId": "act_1", "idempotencyKey": "coordinator-act_1" }),
        );
        assert!(journal.append_durable(THREAD, start.clone()).await.unwrap().fresh);
        // A second starter learns the call was already started, and must not make it.
        assert!(!journal.append_durable(THREAD, start).await.unwrap().fresh);
        let events = journal.read(THREAD).await.unwrap();
        let starts = types(&events)
            .into_iter()
            .filter(|kind| *kind == "action.started")
            .count();
        assert_eq!(starts, 1);
        let last = coordinator_action_key(&events.last().unwrap().payload);
        assert_eq!(last.as_deref(), Some("act_1/action.started"));
        let thread = journal.state(THREAD).await.unwrap().thread.unwrap();
        let action = &thread.actions["act_1"];
        assert_eq!(action.status.as_str(), "approved");
        assert_eq!(orrery_js::json::to_value(&action.args), json!({ "runId": "run_7" }));
        assert_eq!(action.idempotency_key.as_deref(), Some("coordinator-act_1"));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn checks_a_durable_record_like_any_append_and_takes_only_action_records() {
    on_both(async |journal| {
        gated(journal).await;
        // No action yet: an approval does not apply, and nothing is written.
        for input in [approval(), said("x")] {
            refused(journal.append_durable(THREAD, input), ErrorCode::CoordinatorInvalid).await;
        }
        assert_eq!(types(&journal.read(THREAD).await.unwrap()).last(), Some(&"tool.called"));
    })
    .await;
}

/// The key of a record; its origin plays no part.
fn key(kind: &str, payload: Json) -> Option<String> {
    let input = input(kind, daemon(), payload);
    coordinator_action_key(&input.payload)
}

/// #1894. TypeScript also asks about records without the ids they are keyed by; the types here have
/// none.
#[test]
fn keys_a_grant_and_an_end_by_the_mandate_a_use_by_the_mandate_and_its_action_and_nothing_else() {
    let end = json!({ "mandateId": "mnd_1", "reason": "revoked" });
    assert_eq!(key("mandate.ended", end).as_deref(), Some("mnd_1/mandate.ended"));
    let used = json!({ "mandateId": "mnd_1", "actionId": "act_2", "runs": [] });
    assert_eq!(key("mandate.used", used).as_deref(), Some("mnd_1/mandate.used/act_2"));
    let granted = json!({
        "mandateId": "mnd_1",
        "actionId": "act_1",
        "approver": "casey",
        "credentialId": "cred_1",
        "summary": "Cancel run_7",
        "scope": { "tools": ["cancel_run"], "workflows": [], "runs": ["run_7"] },
        "maxActions": 1,
        "expiresAt": FAR,
    });
    assert_eq!(
        key("mandate.granted", granted).as_deref(),
        Some("mnd_1/mandate.granted")
    );
    assert_eq!(coordinator_action_key(&said("x").payload), None);
}

fn watch(until: &str) -> Json {
    json!({
        "watchId": "wch_1",
        "callId": "call_w",
        "turnId": "turn_1",
        "runId": "run_a",
        "until": ["finished"],
        "credentialId": "cred_1",
        "after": 3,
        "maxFires": 50,
        "expiresAt": until,
    })
}

fn fire(fire_id: &str, seq: i64) -> Json {
    json!({
        "watchId": "wch_1",
        "fireId": fire_id,
        "eventSeq": seq,
        "condition": "finished",
        "event": "run.completed",
    })
}

/// #1895
#[test]
fn keys_a_watchs_set_and_end_by_the_watch_and_a_fire_by_the_run_log_event_it_fired_for() {
    let ended = json!({ "watchId": "wch_1", "reason": "cancelled" });
    let withheld = json!({ "watchId": "wch_1", "fireId": "fire_1", "reason": "authority" });
    let withdrawn = json!({ "actionId": "act_1", "reason": "cancelled" });
    for (kind, payload, expected) in [
        ("watch.set", watch(FAR), "wch_1/watch.set"),
        ("watch.ended", ended, "wch_1/watch.ended"),
        ("watch.fired", fire("a", 7), "wch_1/watch.fired/7"),
        ("watch.withheld", withheld, "wch_1/watch.withheld/fire_1"),
        ("action.withdrawn", withdrawn, "act_1/action.withdrawn"),
    ] {
        assert_eq!(key(kind, payload).as_deref(), Some(expected));
    }
}

/// #1895
#[tokio::test(flavor = "local")]
async fn writes_one_fire_per_run_log_event_whatever_fire_id_a_second_writer_chose() {
    let clock = Rc::new(FakeClock::at(1_796_860_800_000));
    let journal = InMemoryCoordinatorJournal::in_memory(CoordinatorJournalOptions {
        clock: Some(clock),
        ..flags(true)
    });
    append_all(
        &journal,
        [opened(THREAD), started("turn_1"), called("call_w", "watch_run")],
    )
    .await;
    let set = input("watch.set", daemon(), watch("2026-12-10T01:00:00.000Z"));
    journal.append_durable(THREAD, set).await.unwrap();
    let record = |fire_id| journal.append_durable(THREAD, input("watch.fired", daemon(), fire(fire_id, 9)));
    assert!(record("fire_a").await.unwrap().fresh);
    let again = record("fire_b").await.unwrap();
    assert!(!again.fresh);
    let CoordinatorEventPayload::WatchFired(fired) = again.event.payload else {
        panic!("not a fire")
    };
    assert_eq!(fired.fire_id, "fire_a");
    let thread = journal.state(THREAD).await.unwrap().thread.unwrap();
    let fires: Vec<_> = thread.watches["wch_1"]
        .fires
        .iter()
        .map(|fire| fire.id.as_str())
        .collect();
    assert_eq!(fires, ["fire_a"]);
}

#[tokio::test(flavor = "local")]
async fn a_durable_record_is_on_disk_for_a_fresh_reader_the_moment_the_append_returns() {
    let dir = TempDir::new();
    let first = on_disk(&dir);
    gated(&first).await;
    first.append_durable(THREAD, proposal()).await.unwrap();
    let fresh = on_disk(&dir);
    assert!(!fresh.append_durable(THREAD, proposal()).await.unwrap().fresh);
    let events = fresh.read(THREAD).await.unwrap();
    let proposals = types(&events).into_iter().filter(|kind| *kind == "action.proposed");
    assert_eq!(proposals.count(), 1);
}

fn file(dir: &TempDir, thread_id: &str) -> String {
    dir.join(&format!("{COORDINATOR_JOURNAL_DIR}/{thread_id}.jsonl"))
}

#[tokio::test(flavor = "local")]
async fn keeps_one_json_event_per_line_under_coordinator_readable_by_a_fresh_process() {
    let dir = TempDir::new();
    converse(&on_disk(&dir)).await;
    let text = read(&file(&dir, THREAD));
    let events: Vec<_> = text
        .trim_end()
        .split('\n')
        .map(|line| CoordinatorEvent::parse(&orrery_js::json::parse(line).unwrap()).unwrap())
        .collect();
    assert_eq!(on_disk(&dir).state(THREAD).await.unwrap(), replayed(&events));
}

type Interloper = Rc<dyn Fn() -> LocalBoxFuture<'static, ()>>;

/// A second writer gets in between this journal's check and its write, as another process would.
struct Interleaved {
    files: JsonlCoordinatorLog,
    interloper: RefCell<Option<Interloper>>,
    always: Cell<bool>,
}

#[async_trait(?Send)]
impl CoordinatorLog for Interleaved {
    async fn write(&self, thread_id: &str, build: BuildEvent<'_>) -> Result<CoordinatorEvent> {
        let interloper = self.interloper.borrow().clone();
        if !self.always.get() {
            self.interloper.take();
        }
        if let Some(interloper) = interloper {
            interloper().await;
        }
        self.files.write(thread_id, build).await
    }

    async fn write_durable(
        &self,
        thread_id: &str,
        expected_seq: i64,
        matches: MatchEvent<'_>,
        build: BuildEvent<'_>,
    ) -> Result<CoordinatorDurableAppend> {
        self.files.write_durable(thread_id, expected_seq, matches, build).await
    }

    async fn read_events(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        self.files.read_events(thread_id).await
    }

    async fn rewrite(&self, thread_id: &str, transform: TransformEvents<'_>) -> Result<()> {
        self.files.rewrite(thread_id, transform).await
    }

    async fn keys(&self) -> Result<Vec<String>> {
        self.files.keys().await
    }
}

/// This process's journal, and the other process's over the same files.
async fn two_writers(dir: &TempDir) -> (JournalOver<Interleaved>, Rc<JsonlCoordinatorJournal>) {
    let log = Interleaved {
        files: JsonlCoordinatorLog::new(dir.path(), None),
        interloper: RefCell::default(),
        always: Cell::new(false),
    };
    let mine = JournalOver::new(log, flags(true));
    mine.append(THREAD, opened(THREAD)).await.unwrap();
    (mine, Rc::new(on_disk(dir)))
}

/// From now on, `theirs` writes `input` before `mine` writes.
fn interlope(mine: &JournalOver<Interleaved>, theirs: &Rc<JsonlCoordinatorJournal>, input: CoordinatorEventInput) {
    let theirs = theirs.clone();
    *mine.log().interloper.borrow_mut() = Some(Rc::new(move || {
        let (theirs, input) = (theirs.clone(), input.clone());
        Box::pin(async move {
            theirs.append(THREAD, input).await.unwrap();
        })
    }));
}

#[tokio::test(flavor = "local")]
async fn rechecks_an_append_whose_sequence_another_writer_took_and_lands_it_after_that_writer() {
    let dir = TempDir::new();
    let (mine, theirs) = two_writers(&dir).await;
    interlope(&mine, &theirs, said("from the other process"));
    assert_eq!(mine.append(THREAD, said("from this one")).await.unwrap().seq, 2);
    assert_eq!(texts(&*theirs).await, ["from the other process", "from this one"]);
}

#[tokio::test(flavor = "local")]
async fn refuses_an_append_the_other_writers_event_made_invalid_instead_of_landing_it_unchecked() {
    let dir = TempDir::new();
    let (mine, theirs) = two_writers(&dir).await;
    mine.append(THREAD, said("go")).await.unwrap();
    interlope(&mine, &theirs, started("turn_theirs"));
    refused(mine.append(THREAD, started("turn_mine")), ErrorCode::CoordinatorInvalid).await;
    let state = mine.state(THREAD).await.unwrap();
    assert_eq!(state.thread.unwrap().running_turn.as_deref(), Some("turn_theirs"));
    assert_eq!(state.next_seq, 3);
}

#[tokio::test(flavor = "local")]
async fn gives_up_with_retry_conflict_when_the_journal_keeps_moving() {
    let dir = TempDir::new();
    let (mine, theirs) = two_writers(&dir).await;
    mine.log().always.set(true);
    interlope(&mine, &theirs, said("again"));
    refused(mine.append(THREAD, said("mine")), ErrorCode::RetryConflict).await;
    let texts = texts(&*theirs).await;
    assert!(texts.iter().all(|text| text == "again"), "{texts:?}");
}

#[tokio::test(flavor = "local")]
async fn lands_concurrent_appends_from_two_writers_gap_free() {
    let dir = TempDir::new();
    let writers = [on_disk(&dir), on_disk(&dir)];
    writers[0].append(THREAD, opened(THREAD)).await.unwrap();
    let appends = (0..10).map(|n| writers[n % 2].append(THREAD, said(&format!("message {n}"))));
    for appended in join_all(appends).await {
        appended.unwrap();
    }
    let events = writers[0].read(THREAD).await.unwrap();
    assert_eq!(seqs(&events), (0..11).collect::<Vec<_>>());
    assert_eq!(texts(&writers[1]).await.len(), 10);
}

#[tokio::test(flavor = "local")]
async fn never_creates_the_directory_on_a_read_a_list_or_a_refused_purge() {
    let dir = TempDir::new();
    let journal = on_disk(&dir);
    assert_eq!(journal.read(THREAD).await.unwrap(), []);
    assert_eq!(journal.state(THREAD).await.unwrap().thread, None);
    assert!(journal.list().await.unwrap().is_empty());
    refused(journal.purge(THREAD), ErrorCode::CoordinatorInvalid).await;
    assert!(names_in(dir.path()).is_empty());
}

/// Adds `text` to the end of a journal, past the store.
fn add_raw(file: &str, text: &str) {
    let mut content = read(file);
    content.push_str(text);
    std::fs::write(file, content).unwrap();
}

#[tokio::test(flavor = "local")]
async fn does_not_show_an_uncommitted_final_line_which_the_next_append_replaces() {
    let dir = TempDir::new();
    let journal = on_disk(&dir);
    journal.append(THREAD, opened(THREAD)).await.unwrap();
    // A complete event whose append never returned: no newline after it.
    let mut torn = orrery_js::json::to_value(&journal.read(THREAD).await.unwrap()[0]);
    torn["seq"] = json!(1);
    torn["type"] = json!("thread.closed");
    torn["payload"] = json!({});
    add_raw(&file(&dir, THREAD), &orrery_js::json::stringify(&torn));
    let state = journal.state(THREAD).await.unwrap();
    assert_eq!(state.next_seq, 1);
    assert_eq!(state.thread.unwrap().status.as_str(), "open");
    assert_eq!(journal.append(THREAD, said("still open")).await.unwrap().seq, 1);
    assert_eq!(
        types(&journal.read(THREAD).await.unwrap()),
        ["thread.opened", "message.user"]
    );
}

#[tokio::test(flavor = "local")]
async fn refuses_a_journal_that_opens_another_thread_so_a_copied_file_lends_no_owner() {
    let dir = TempDir::new();
    let journal = on_disk(&dir);
    append_all(&journal, [opened(THREAD), closed()]).await;
    std::fs::copy(file(&dir, THREAD), file(&dir, OTHER)).unwrap();
    refused(journal.state(OTHER), ErrorCode::CoordinatorInvalid).await;
    refused(journal.append(OTHER, said("hi")), ErrorCode::CoordinatorInvalid).await;
    refused(journal.purge(OTHER), ErrorCode::CoordinatorInvalid).await;
}

#[tokio::test(flavor = "local")]
async fn refuses_a_line_that_is_not_an_event_as_coordinator_invalid() {
    let dir = TempDir::new();
    let journal = on_disk(&dir);
    journal.append(THREAD, opened(THREAD)).await.unwrap();
    add_raw(&file(&dir, THREAD), "{\"seq\":1,\"bogus\":true}\n");
    refused(journal.state(THREAD), ErrorCode::CoordinatorInvalid).await;
}

#[tokio::test(flavor = "local")]
async fn refuses_every_call_and_creates_nothing_on_disk_with_the_flag_off() {
    let dir = TempDir::new();
    let journal = JsonlCoordinatorJournal::on_disk(dir.path(), flags(false));
    refused(journal.append(THREAD, opened(THREAD)), ErrorCode::NotSupported).await;
    refused(journal.read(THREAD), ErrorCode::NotSupported).await;
    refused(journal.state(THREAD), ErrorCode::NotSupported).await;
    refused(journal.list(), ErrorCode::NotSupported).await;
    refused(journal.purge(THREAD), ErrorCode::NotSupported).await;
    assert!(names_in(dir.path()).is_empty());
}

/// The process's own environment, which [`only_features`] stands in for.
#[tokio::test(flavor = "local")]
async fn reads_the_processs_environment_by_default() {
    let dir = TempDir::new();
    let journal = JsonlCoordinatorJournal::on_disk(dir.path(), CoordinatorJournalOptions::default());
    {
        let _none = only_features(&[]);
        refused(journal.list(), ErrorCode::NotSupported).await;
        assert!(names_in(dir.path()).is_empty());
    }
    let _coordinator = only_features(&["coordinator"]);
    assert!(journal.list().await.unwrap().is_empty());
}
