//! #1937: the hook journal. The conformance suite on the memory backend and on the files (which are
//! the same beside a SQLite store: the journal is given a directory and has no table), then what
//! only the files can show: a refused write changes no byte, an unterminated last line included, and
//! a healthy write cuts that line off.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use orrery_base::{Clock, ErrorCode, FakeClock, Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_model::{HookAssurance, HookEventName as Event};
use orrery_store::{
    HOOK_JOURNAL_DIR, HookAttemptOutcome, HookAttemptOutcomeCompletion, HookDelivery, HookDeliveryHook,
    HookDeliveryOpen, HookDeliveryReason, HookDeliveryReopen, HookDeliveryRetry, HookDeliverySettle,
    HookDeliveryState as State, HookFailureReason as Failure, HookJournal, HookJournalCursor, HookJournalCursorSource,
    HookJournalGuard, HookJournalRecord, HookJournalWrite, HookJournalWriteAt, HookJournalWriteOptions, HookSkipReason,
    InMemoryHookJournal, JsonlHookJournal, STORE_CONTRACT_VERSIONS, StoreSeam, hook_journal_id, open_hook_journal,
};
use orrery_sys::fs::FileHandle;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, at, count, fail_once, read, typed, write};

const RUN_ID: &str = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
const RUN: HookJournalCursorSource = HookJournalCursorSource::Run;
const DAEMON: HookJournalCursorSource = HookJournalCursorSource::Daemon;

fn journal_id() -> String {
    hook_journal_id(RUN, RUN_ID)
}

fn delivery_id_of(n: i64) -> String {
    format!("hd_{n:026}")
}

fn hook(name: &str) -> HookDeliveryHook {
    HookDeliveryHook {
        r#ref: format!("daemon/{name}"),
        id: name.to_owned(),
    }
}

fn cursor(source: HookJournalCursorSource, key: &str, seq: i64) -> HookJournalCursor {
    HookJournalCursor {
        source,
        key: key.to_owned(),
        seq,
        index: 0,
    }
}

fn opening(n: i64) -> HookDeliveryOpen {
    HookDeliveryOpen {
        delivery_id: delivery_id_of(n),
        hook: hook("notify"),
        event: Event::RunFinished,
        cursor: cursor(RUN, RUN_ID, n),
        run_id: Some(RUN_ID.to_owned()),
        step_run_id: None,
        lifecycle: None,
        skipped: None,
    }
}

fn started_event() -> Json {
    json!({ "version": 1, "name": "daemon.started", "at": "2026-12-10T21:00:00.000Z", "payload": {} })
}

fn clock() -> Rc<dyn Clock> {
    // 2026-12-10T21:00:00.000Z
    Rc::new(FakeClock::at(1_796_936_400_000))
}

fn plain() -> HookJournalWriteOptions {
    HookJournalWriteOptions::default()
}

fn guarded(check: impl AsyncFn() -> Result<()> + 'static) -> HookJournalWriteOptions {
    let check = Rc::new(check);
    let guard: HookJournalGuard = Rc::new(move || {
        let check = check.clone();
        Box::pin(async move { check().await })
    });
    HookJournalWriteOptions { guard: Some(guard) }
}

fn lease_lost() -> HookJournalWriteOptions {
    guarded(async || Err(OrreryError::plain("lease lost")))
}

fn failed(reason: Failure) -> HookDeliverySettle {
    HookDeliverySettle::Failed { reason, outcome: None }
}

fn succeeded() -> HookDeliverySettle {
    HookDeliverySettle::Succeeded { outcome: None }
}

fn again(reason: Failure) -> HookDeliveryRetry {
    HookDeliveryRetry {
        reason,
        not_before: None,
        outcome: None,
    }
}

/// One backend of the suite. `reopen` is a new handle with nothing shared in memory, as a restarted
/// daemon has; the memory backend's is the same handle.
struct Backend {
    journal: Rc<dyn HookJournal>,
    dir: Option<TempDir>,
}

impl Backend {
    fn memory() -> Self {
        Backend {
            journal: Rc::new(InMemoryHookJournal::new(Some(clock()))),
            dir: None,
        }
    }

    fn file() -> Self {
        let dir = TempDir::new();
        Backend {
            journal: Rc::new(open_hook_journal(dir.path(), Some(clock()))),
            dir: Some(dir),
        }
    }

    fn reopen(&self) -> Rc<dyn HookJournal> {
        match &self.dir {
            Some(dir) => Rc::new(open_hook_journal(dir.path(), Some(clock()))),
            None => self.journal.clone(),
        }
    }
}

/// Run `test` on every backend.
fn each(test: impl AsyncFn(&Backend, &dyn HookJournal, &str)) {
    for backend in [Backend::memory(), Backend::file()] {
        local(test(&backend, &*backend.journal, &journal_id()));
    }
}

fn seqs(records: &[HookJournalRecord]) -> Vec<i64> {
    records.iter().map(HookJournalRecord::seq).collect()
}

fn types(records: &[HookJournalRecord]) -> Vec<&'static str> {
    let types = records.iter().map(HookJournalRecord::r#type);
    types.map(|name| name.trim_start_matches("hook.delivery.")).collect()
}

/// A write's `fresh`, and its delivery's state and attempts.
#[track_caller]
fn assert_write(written: &HookJournalWrite, fresh: bool, state: State, attempts: i64) {
    let HookJournalWrite { delivery, fresh: wrote } = written;
    assert_eq!((*wrote, delivery.state, delivery.attempts), (fresh, state, attempts));
}

#[test]
fn opens_a_delivery_once_whatever_state_it_reached() {
    each(async |backend, journal, id| {
        let first = journal.open(id, opening(1), plain()).await.unwrap();
        assert_write(&first, true, State::Pending, 0);
        assert_eq!(first.delivery.redeliveries, 0);
        journal.start(id, &delivery_id_of(1), 1, plain()).await.unwrap();
        // A restart that sees the same event (and now another trust answer) records nothing new.
        let skipped = HookDeliveryOpen {
            skipped: Some(HookSkipReason::Untrusted),
            ..opening(1)
        };
        let again = backend.reopen().open(id, skipped, plain()).await.unwrap();
        assert_write(&again, false, State::Running, 1);
        assert_eq!(backend.reopen().read(id).await.unwrap().len(), 2);
    });
}

#[test]
fn refuses_one_delivery_id_for_another_event_hook_or_place() {
    each(async |_, journal, id| {
        journal.open(id, opening(1), plain()).await.unwrap();
        let others = [
            HookDeliveryOpen {
                hook: hook("other"),
                ..opening(1)
            },
            HookDeliveryOpen {
                event: Event::RunStarted,
                ..opening(1)
            },
            HookDeliveryOpen {
                cursor: cursor(RUN, RUN_ID, 2),
                ..opening(1)
            },
        ];
        for other in others {
            assert_code(journal.open(id, other, plain()).await, ErrorCode::RetryConflict);
        }
        assert_eq!(journal.read(id).await.unwrap().len(), 1);
    });
}

#[test]
fn walks_to_one_final_state_and_marks_later_attempts_as_redeliveries() {
    each(async |backend, journal, id| {
        let delivery = delivery_id_of(2);
        journal.open(id, opening(2), plain()).await.unwrap();
        let one = journal.start(id, &delivery, 1, plain()).await.unwrap();
        assert_write(&one, true, State::Running, 1);
        let retry = HookDeliveryRetry {
            reason: Failure::Spawn,
            not_before: Some("2026-12-10T21:00:01.000Z".to_owned()),
            outcome: Some(HookAttemptOutcome {
                completion: Some(HookAttemptOutcomeCompletion::NotStarted),
                ..Default::default()
            }),
        };
        let retried = journal.retry(id, &delivery, 1, retry, plain()).await.unwrap();
        assert_write(&retried, true, State::Pending, 1);
        assert_eq!(retried.delivery.reason, Some(HookDeliveryReason::Spawn));
        assert_eq!(retried.delivery.not_before.as_deref(), Some("2026-12-10T21:00:01.000Z"));
        journal.start(id, &delivery, 2, plain()).await.unwrap();
        let outcome = HookAttemptOutcome {
            duration_ms: Some(3),
            ..Default::default()
        };
        let end = HookDeliverySettle::Succeeded { outcome: Some(outcome) };
        let done = journal.settle(id, &delivery, 2, end, plain()).await.unwrap();
        assert_write(&done, true, State::Succeeded, 2);
        assert_eq!(done.delivery.reason, None);
        let records = backend.reopen().read(id).await.unwrap();
        assert_eq!(types(&records), ["opened", "started", "retried", "started", "settled"]);
        let redelivery = records.iter().filter_map(|record| match record {
            HookJournalRecord::HookDeliveryStarted(started) => Some(started.redelivery),
            _ => None,
        });
        assert_eq!(redelivery.collect::<Vec<_>>(), [false, true]);
        assert_eq!(seqs(&records), [0, 1, 2, 3, 4]);
    });
}

#[test]
fn keeps_exactly_one_final_state() {
    each(async |backend, journal, id| {
        let delivery = delivery_id_of(3);
        let end = || failed(Failure::CompletionUnverified);
        journal.open(id, opening(3), plain()).await.unwrap();
        journal.start(id, &delivery, 1, plain()).await.unwrap();
        journal.settle(id, &delivery, 1, end(), plain()).await.unwrap();
        let skip = HookDeliverySettle::Skipped {
            reason: HookSkipReason::Untrusted,
        };
        for other in [succeeded(), skip] {
            let refused = journal.settle(id, &delivery, 1, other, plain()).await;
            assert_code(refused, ErrorCode::RetryConflict);
        }
        assert_code(journal.start(id, &delivery, 2, plain()).await, ErrorCode::RevisionStale);
        let replay = backend.reopen().settle(id, &delivery, 1, end(), plain()).await.unwrap();
        assert_write(&replay, false, State::Failed, 1);
        assert_eq!(replay.delivery.reason, Some(HookDeliveryReason::CompletionUnverified));
        let records = backend.reopen().read(id).await.unwrap();
        assert_eq!(types(&records), ["opened", "started", "settled"]);
    });
}

#[test]
fn allows_at_most_five_attempts_and_counts_a_crashs_redelivery() {
    each(async |_, journal, id| {
        let delivery = delivery_id_of(4);
        journal.open(id, opening(4), plain()).await.unwrap();
        journal.start(id, &delivery, 1, plain()).await.unwrap();
        let interrupted = again(Failure::Interrupted);
        let interrupted = journal.retry(id, &delivery, 1, interrupted, plain()).await.unwrap();
        assert_write(&interrupted, true, State::Pending, 1);
        assert_eq!(interrupted.delivery.reason, Some(HookDeliveryReason::Interrupted));
        let two = journal.start(id, &delivery, 2, plain()).await.unwrap();
        assert_eq!(two.delivery.redeliveries, 1);
        for attempt in 2..5 {
            let retry = again(Failure::Timeout);
            journal.retry(id, &delivery, attempt, retry, plain()).await.unwrap();
            journal.start(id, &delivery, attempt + 1, plain()).await.unwrap();
        }
        let sixth = journal.retry(id, &delivery, 5, again(Failure::Timeout), plain()).await;
        assert_code(sixth, ErrorCode::RevisionStale);
        assert_code(journal.start(id, &delivery, 6, plain()).await, ErrorCode::Internal);
        let end = failed(Failure::Timeout);
        let failed = journal.settle(id, &delivery, 5, end, plain()).await.unwrap();
        assert_write(&failed, true, State::Failed, 5);
        assert_eq!(failed.delivery.redeliveries, 1);
    });
}

#[test]
fn refuses_what_its_fold_does_not_allow() {
    each(async |_, journal, id| {
        let delivery = delivery_id_of(5);
        let stale = |refused| assert_code(refused, ErrorCode::RevisionStale);
        stale(journal.start(id, &delivery, 1, plain()).await);
        journal.open(id, opening(5), plain()).await.unwrap();
        stale(journal.settle(id, &delivery, 0, succeeded(), plain()).await);
        stale(journal.start(id, &delivery, 2, plain()).await);
        stale(journal.retry(id, &delivery, 1, again(Failure::Spawn), plain()).await);
        // Skipped from pending: nothing ran, so nothing is attempted.
        let skip = HookDeliverySettle::Skipped {
            reason: HookSkipReason::ProgramChanged,
        };
        journal.settle(id, &delivery, 0, skip, plain()).await.unwrap();
        let full = HookDeliveryOpen {
            skipped: Some(HookSkipReason::Backlog),
            ..opening(6)
        };
        let skipped = journal.open(id, full, plain()).await.unwrap();
        assert_write(&skipped, true, State::Skipped, 0);
        assert_eq!(skipped.delivery.reason, Some(HookDeliveryReason::Backlog));
        stale(journal.start(id, &delivery_id_of(6), 1, plain()).await);
        assert_eq!(journal.read(id).await.unwrap().len(), 3);
    });
}

/// A free-text reason, which the TypeScript suite tries too, does not compile here.
#[test]
fn refuses_a_gate_event_or_a_malformed_id_before_any_io() {
    each(async |_, journal, id| {
        let gate = HookDeliveryOpen {
            event: Event::ToolPre,
            ..opening(7)
        };
        let gate = assert_code(journal.open(id, gate, plain()).await, ErrorCode::Internal);
        assert_eq!(gate.message(), "not a hook journal change: event");
        let unnamed = HookDeliveryOpen {
            delivery_id: "hd_not-an-id".to_owned(),
            ..opening(7)
        };
        let unnamed = assert_code(journal.open(id, unnamed, plain()).await, ErrorCode::Internal);
        assert_eq!(unnamed.message(), "not a hook journal change: deliveryId");
        journal.open(id, opening(7), plain()).await.unwrap();
        for bad in ["../escape", "", "Run", "con", "com1", "-a", &"a".repeat(129)] {
            assert_code(journal.open(bad, opening(8), plain()).await, ErrorCode::Internal);
            assert_code(journal.read(bad).await, ErrorCode::Internal);
        }
        assert_eq!(journal.read(id).await.unwrap().len(), 1);
    });
}

#[test]
fn leaves_the_journal_as_it_was_when_the_guard_refuses() {
    each(async |_, journal, id| {
        journal.open(id, opening(9), plain()).await.unwrap();
        let before = journal.read(id).await.unwrap();
        let start = journal.start(id, &delivery_id_of(9), 1, lease_lost()).await;
        assert_eq!(start.unwrap_err().message(), "lease lost");
        // A replay is refused too.
        let replay = journal.open(id, opening(9), lease_lost()).await;
        assert_eq!(replay.unwrap_err().message(), "lease lost");
        let later = guarded(async || {
            tokio::task::yield_now().await;
            Err(OrreryError::plain("no"))
        });
        let refused = journal.open(id, opening(10), later).await;
        assert_eq!(refused.unwrap_err().message(), "no");
        assert_eq!(journal.read(id).await.unwrap(), before);
    });
}

#[test]
fn keeps_a_daemon_level_event_whole_and_only_that() {
    each(async |backend, journal, id| {
        let daemon = hook_journal_id(DAEMON, "boot-1");
        assert_eq!(daemon, "daemon");
        let hello = |n: i64, seq| HookDeliveryOpen {
            hook: hook("hello"),
            event: Event::DaemonStarted,
            cursor: cursor(DAEMON, "boot-1", seq),
            run_id: None,
            ..opening(n)
        };
        let whole = HookDeliveryOpen {
            lifecycle: Some(typed(started_event())),
            ..hello(11, 0)
        };
        let opened = journal.open(&daemon, whole, plain()).await.unwrap();
        assert_eq!(opened.delivery.lifecycle, Some(typed(started_event())));
        let deliveries = backend.reopen().deliveries(&daemon).await.unwrap();
        assert_eq!(deliveries[0].lifecycle, Some(typed(started_event())));
        let of_a_run = HookDeliveryOpen {
            lifecycle: Some(typed(started_event())),
            ..opening(12)
        };
        assert_code(journal.open(id, of_a_run, plain()).await, ErrorCode::RevisionStale);
        let without = journal.open(&daemon, hello(13, 1), plain()).await;
        assert_code(without, ErrorCode::RevisionStale);
    });
}

#[test]
fn names_journals_portably_and_lists_them() {
    each(async |backend, journal, id| {
        let hex = id.strip_prefix("run-").unwrap();
        assert!(hex.len() == 40 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let plan = |key| hook_journal_id(HookJournalCursorSource::Plan, key);
        assert_ne!(plan("Plan"), plan("plan"));
        assert!(journal.list().await.unwrap().is_empty());
        assert!(journal.read(id).await.unwrap().is_empty());
        journal.open(id, opening(14), plain()).await.unwrap();
        let changed = HookDeliveryOpen {
            event: Event::PlanChanged,
            run_id: None,
            ..opening(15)
        };
        journal.open(&plan("p1"), changed, plain()).await.unwrap();
        let mut both = [id.to_owned(), plan("p1")];
        both.sort();
        assert_eq!(backend.reopen().list().await.unwrap(), both);
    });
}

#[test]
fn survives_a_restart() {
    local(async {
        let (backend, id) = (Backend::file(), journal_id());
        backend.journal.open(&id, opening(17), plain()).await.unwrap();
        let delivery = delivery_id_of(17);
        backend.journal.start(&id, &delivery, 1, plain()).await.unwrap();
        let after = backend.reopen().deliveries(&id).await.unwrap();
        let brief = |it: &HookDelivery| (it.delivery_id.clone(), it.state, it.attempts);
        assert_eq!(
            after.iter().map(brief).collect::<Vec<_>>(),
            [(delivery, State::Running, 1)]
        );
    });
}

#[test]
fn reopens_a_failed_delivery_under_its_own_id() {
    each(async |backend, journal, id| {
        let delivery = delivery_id_of(9);
        let to = |round, attempts| HookDeliveryReopen { round, attempts };
        let unverified = || failed(Failure::CompletionUnverified);
        journal.open(id, opening(9), plain()).await.unwrap();
        journal.start(id, &delivery, 1, plain()).await.unwrap();
        journal.settle(id, &delivery, 1, unverified(), plain()).await.unwrap();
        // Only from failed, in the next round, with the attempts it has.
        for expected in [to(2, 1), to(1, 0)] {
            let refused = journal.reopen(id, &delivery, expected, plain()).await;
            assert_code(refused, ErrorCode::RevisionStale);
        }
        let reopened = journal.reopen(id, &delivery, to(1, 1), plain()).await.unwrap();
        assert_write(&reopened, true, State::Pending, 1);
        assert_eq!((reopened.delivery.reopened, reopened.delivery.reason), (Some(1), None));
        // The same reopen again is a replay; the earlier round's end replays as itself.
        let restarted = backend.reopen();
        let replay = restarted.reopen(id, &delivery, to(1, 1), plain()).await.unwrap();
        assert!(!replay.fresh);
        let ended = restarted.settle(id, &delivery, 1, unverified(), plain()).await.unwrap();
        assert!(!ended.fresh);
        assert_eq!(backend.reopen().deliveries(id).await.unwrap()[0].state, State::Pending);
        let two = journal.start(id, &delivery, 2, plain()).await.unwrap();
        assert_write(&two, true, State::Running, 2);
        let done = journal.settle(id, &delivery, 2, succeeded(), plain()).await.unwrap();
        assert_write(&done, true, State::Succeeded, 2);
        assert_eq!(done.delivery.reopened, Some(1));
        let records = backend.reopen().read(id).await.unwrap();
        let expected = ["opened", "started", "settled", "reopened", "started", "settled"];
        assert_eq!(types(&records), expected);
        let HookJournalRecord::HookDeliveryStarted(second) = &records[4] else {
            panic!("the fifth record is a start");
        };
        assert_eq!((second.attempt, second.redelivery), (2, true));
        // A succeeded delivery is not reopened.
        let refused = journal.reopen(id, &delivery, to(2, 2), plain()).await;
        assert_code(refused, ErrorCode::RevisionStale);
    });
}

#[test]
fn does_not_reopen_a_delivery_with_no_attempt_left() {
    each(async |_, journal, id| {
        let delivery = delivery_id_of(10);
        journal.open(id, opening(10), plain()).await.unwrap();
        for attempt in 1..=5 {
            journal.start(id, &delivery, attempt, plain()).await.unwrap();
            if attempt < 5 {
                let retry = again(Failure::Spawn);
                journal.retry(id, &delivery, attempt, retry, plain()).await.unwrap();
            }
        }
        let end = failed(Failure::Spawn);
        journal.settle(id, &delivery, 5, end, plain()).await.unwrap();
        // Five attempts is the most a delivery has: the change itself is refused before any I/O.
        let expected = HookDeliveryReopen { round: 1, attempts: 5 };
        let refused = journal.reopen(id, &delivery, expected, plain()).await;
        assert_code(refused, ErrorCode::Internal);
        assert_eq!(journal.read(id).await.unwrap().len(), 11);
    });
}

// ------------------------------------------------------------- the files

/// Two deliveries in a file journal.
async fn two_open() -> (TempDir, JsonlHookJournal, String) {
    let dir = TempDir::new();
    let journal = open_hook_journal(dir.path(), Some(clock()));
    for n in [1, 2] {
        journal.open(&journal_id(), opening(n), plain()).await.unwrap();
    }
    let file = journal.file(&journal_id());
    (dir, journal, file)
}

/// A complete record another write left without its newline: never acknowledged.
fn unterminated(seq: i64, n: i64) -> String {
    let record = json!({
        "deliveryId": delivery_id_of(n),
        "hook": hook("notify"),
        "event": "run.finished",
        "cursor": cursor(RUN, RUN_ID, n),
        "runId": RUN_ID,
        "type": "hook.delivery.opened",
        "v": 1,
        "seq": seq,
        "at": "2026-12-10T21:00:00.000Z",
    });
    orrery_js::json::stringify(&record)
}

fn append(file: &str, text: &str) {
    write(file, read(file) + text);
}

#[test]
fn is_one_more_seam_at_contract_version_1() {
    assert!(STORE_CONTRACT_VERSIONS.contains(&(StoreSeam::HookJournal, 1)));
}

/// What the TypeScript journal writes for the same calls.
#[test]
fn writes_the_records_typescript_writes() {
    local(async {
        let dir = TempDir::new();
        let journal = open_hook_journal(dir.path(), Some(clock()));
        let id = journal_id();
        journal.open(&id, opening(1), plain()).await.unwrap();
        journal.start(&id, &delivery_id_of(1), 1, plain()).await.unwrap();
        let outcome = HookAttemptOutcome {
            completion: Some(HookAttemptOutcomeCompletion::Observed),
            assurance: Some(HookAssurance::Job),
            exit_code: Some(None),
            duration_ms: Some(4),
            http_status: None,
        };
        let end = HookDeliverySettle::Failed {
            reason: Failure::Signal,
            outcome: Some(outcome),
        };
        journal.settle(&id, &delivery_id_of(1), 1, end, plain()).await.unwrap();
        assert_eq!(journal.file(&id), dir.join(&format!("{HOOK_JOURNAL_DIR}/{id}.jsonl")));
        let at = r#""at":"2026-12-10T21:00:00.000Z","deliveryId":"hd_00000000000000000000000001""#;
        let hook = r#""hook":{"ref":"daemon/notify","id":"notify"},"event":"run.finished""#;
        let cursor = format!(r#""cursor":{{"source":"run","key":"{RUN_ID}","seq":1,"index":0}}"#);
        let expected = [
            format!(r#"{{"type":"hook.delivery.opened","v":1,"seq":0,{at},{hook},{cursor},"runId":"{RUN_ID}"}}"#),
            format!(r#"{{"type":"hook.delivery.started","v":1,"seq":1,{at},"attempt":1,"redelivery":false}}"#),
            format!(
                r#"{{"type":"hook.delivery.settled","v":1,"seq":2,{at},"attempt":1,"state":"failed","reason":"signal","outcome":{{"completion":"observed","assurance":"job","exitCode":null,"durationMs":4}}}}"#
            ),
            String::new(),
        ];
        assert_eq!(read(&journal.file(&id)), expected.join("\n"));
    });
}

#[test]
fn changes_no_byte_when_the_guard_refuses_over_an_unterminated_line() {
    local(async {
        let (_dir, journal, file) = two_open().await;
        append(&file, &unterminated(2, 3));
        let before = read(&file);
        // A different key, the tail's own key, and a replay of a committed key: all refused untouched.
        for n in [4, 3, 1] {
            let refused = journal.open(&journal_id(), opening(n), lease_lost()).await;
            assert_eq!(refused.unwrap_err().message(), "lease lost");
        }
        assert_eq!(read(&file), before);
        // Readers never see the unterminated line.
        assert_eq!(seqs(&journal.read(&journal_id()).await.unwrap()), [0, 1]);
    });
}

#[test]
fn changes_no_byte_when_the_change_is_refused_over_such_a_line() {
    local(async {
        let (_dir, journal, file) = two_open().await;
        append(&file, &unterminated(2, 3));
        let before = read(&file);
        let start = journal.start(&journal_id(), &delivery_id_of(9), 1, plain()).await;
        assert_code(start, ErrorCode::RevisionStale);
        let other = HookDeliveryOpen {
            event: Event::RunStarted,
            ..opening(1)
        };
        let conflict = journal.open(&journal_id(), other, plain()).await;
        assert_code(conflict, ErrorCode::RetryConflict);
        assert_eq!(read(&file), before);
    });
}

#[test]
fn cuts_an_unacknowledged_last_line_off_when_a_write_goes_ahead() {
    local(async {
        let (_dir, journal, file) = two_open().await;
        let id = journal_id();
        append(&file, &unterminated(2, 3));
        assert!(journal.open(&id, opening(4), plain()).await.unwrap().fresh);
        let records = journal.read(&id).await.unwrap();
        let ids: Vec<_> = records.iter().map(HookJournalRecord::delivery_id).collect();
        assert_eq!(ids, [1, 2, 4].map(delivery_id_of));
        assert_eq!(seqs(&records), [0, 1, 2]);
        append(&file, r#"{"type":"hook.deliv"#);
        journal.start(&id, &delivery_id_of(4), 1, plain()).await.unwrap();
        assert!(read(&file).ends_with('\n'));
        assert_eq!(seqs(&journal.read(&id).await.unwrap()), [0, 1, 2, 3]);
    });
}

#[test]
fn refuses_a_damaged_committed_record_and_writes_nothing() {
    local(async {
        let (_dir, journal, file) = two_open().await;
        let (id, good) = (journal_id(), read(&file));
        let lines: Vec<&str> = good.split('\n').collect();
        write(&file, format!("{}\n{{not json\n", lines[0]));
        let before = read(&file);
        let unread = assert_code(journal.read(&id).await, ErrorCode::StoreFormat);
        let expected = format!("hook journal {id} is damaged: record 1 is not JSON");
        assert_eq!(unread.message(), expected);
        let unwritten = journal.open(&id, opening(5), plain()).await;
        assert_code(unwritten, ErrorCode::StoreFormat);
        assert_eq!(read(&file), before);
        // A gap in the sequence is damage too.
        write(&file, format!("{}\n", lines[1]));
        assert_code(journal.deliveries(&id).await, ErrorCode::StoreFormat);
    });
}

#[test]
fn serializes_writers_on_separate_handles_as_two_processes_would_be() {
    local(async {
        let (dir, journal, _) = two_open().await;
        let (other, id) = (open_hook_journal(dir.path(), None), journal_id());
        let (a, b, c, d) = futures_util::join!(
            journal.open(&id, opening(3), plain()),
            other.open(&id, opening(4), plain()),
            journal.open(&id, opening(5), plain()),
            other.open(&id, opening(6), plain()),
        );
        assert!([a, b, c, d].into_iter().all(|written| written.unwrap().fresh));
        assert_eq!(seqs(&journal.read(&id).await.unwrap()), [0, 1, 2, 3, 4, 5]);
    });
}

/// Writes at most `cut` bytes of each asked range, then none at all once `stall_after` writes are spent.
fn short_writes(dir: &TempDir, cut: usize, stall_after: usize) -> (JsonlHookJournal, Rc<Cell<usize>>) {
    let writes = Rc::new(Cell::new(0));
    let counted = writes.clone();
    let write_at: HookJournalWriteAt = Rc::new(
        move |handle: FileHandle, mut bytes: Vec<u8>, position| -> LocalBoxFuture<'static, _> {
            counted.set(counted.get() + 1);
            let stalled = counted.get() > stall_after;
            Box::pin(async move {
                if stalled {
                    return Ok(0);
                }
                bytes.truncate(cut);
                handle.write(bytes, Some(position)).await
            })
        },
    );
    let journal = JsonlHookJournal::writing_with(dir.path(), Some(clock()), write_at);
    (journal, writes)
}

#[test]
fn never_acknowledges_a_record_whose_line_was_only_partly_written() {
    local(async {
        let (dir, id) = (TempDir::new(), journal_id());
        let fresh = open_hook_journal(dir.path(), Some(clock()));
        fresh.open(&id, opening(1), plain()).await.unwrap();
        let (short, writes) = short_writes(&dir, 7, 1);
        let refused = short.open(&id, opening(2), plain()).await.unwrap_err();
        assert!(refused.message().ends_with("the record was not acknowledged"));
        assert_eq!(writes.get(), 2);
        // The partial bytes are on disk, but never readable as a record.
        assert!(!read(&short.file(&id)).ends_with('\n'));
        let fresh = open_hook_journal(dir.path(), Some(clock()));
        assert_eq!(seqs(&fresh.read(&id).await.unwrap()), [0]);
        // The next write cuts the torn tail and goes ahead.
        assert!(fresh.open(&id, opening(2), plain()).await.unwrap().fresh);
        let records = fresh.read(&id).await.unwrap();
        assert_eq!(seqs(&records), [0, 1]);
        assert_eq!(records[1].delivery_id(), delivery_id_of(2));
    });
}

#[test]
fn finishes_a_line_written_in_several_short_pieces_before_acknowledging_it() {
    local(async {
        let (dir, id) = (TempDir::new(), journal_id());
        let (short, writes) = short_writes(&dir, 5, usize::MAX);
        assert!(short.open(&id, opening(1), plain()).await.unwrap().fresh);
        assert!(writes.get() > 1);
        assert!(read(&short.file(&id)).ends_with('\n'));
        let again = open_hook_journal(dir.path(), None);
        assert_eq!(again.read(&id).await.unwrap()[0].delivery_id(), delivery_id_of(1));
    });
}

// Windows syncs no directory.
#[cfg(unix)]
#[test]
fn syncs_the_store_directorys_entry_after_an_earlier_refused_first_call_created_it() {
    local(async {
        let (dir, id) = (TempDir::new(), journal_id());
        let new = || open_hook_journal(dir.path(), Some(clock()));
        let (synced, _guard) = count("fsync", at(dir.path()));
        let refused = new().open(&id, opening(1), lease_lost()).await;
        assert_eq!(refused.unwrap_err().message(), "lease lost");
        // The directory now exists, but nothing was acknowledged and nothing synced it.
        assert!(std::fs::exists(dir.join(HOOK_JOURNAL_DIR)).unwrap());
        assert_eq!(synced.load(Ordering::SeqCst), 0);
        assert!(new().open(&id, opening(1), plain()).await.unwrap().fresh);
        assert_eq!(synced.load(Ordering::SeqCst), 1);
        // An idempotent replay in a new instance acknowledges too, so it covers the entry as well.
        assert!(!new().open(&id, opening(1), plain()).await.unwrap().fresh);
        assert_eq!(synced.load(Ordering::SeqCst), 2);
    });
}

// Windows syncs no directory.
#[cfg(unix)]
#[test]
fn does_not_acknowledge_when_the_store_directorys_sync_fails_and_retries_it() {
    local(async {
        let (dir, id) = (TempDir::new(), journal_id());
        let journal = open_hook_journal(dir.path(), Some(clock()));
        let fault = fail_once("fsync", at(dir.path()));
        assert!(journal.open(&id, opening(1), plain()).await.is_err());
        assert!(fault.happened());
        // The record's line is written but was never acknowledged; the replay now acknowledges it durably.
        let (synced, _guard) = count("fsync", at(dir.path()));
        assert!(!journal.open(&id, opening(1), plain()).await.unwrap().fresh);
        assert_eq!(synced.load(Ordering::SeqCst), 1);
    });
}
