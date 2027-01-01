//! The usage ledger (#345): entries read from a run's log add up to the run's own figure, recording
//! again adds nothing, a late report corrects an entry and leaves the old one in the file, what a
//! provider charged stands over an estimate, and windows share no turn.

use std::cell::Cell;
use std::rc::Rc;

use futures_util::future::join;
use orrery_base::{Clock, ErrorCode, FakeClock, Json, json};
use orrery_core::events::RunUsageFold;
use orrery_core::usage::{UsageGroup, UsageWindow, run_usage_entries, summarize_usage};
use orrery_core::util::hash::sha256_bytes;
use orrery_js::date;
use orrery_js::json::{from_value, to_value};
use orrery_model::{OrreryEvent, OrreryEventInput, USAGE_ENTRY_SCHEMA, UsageEntry};
use orrery_store::{EventStore as _, InMemoryEventStore, UsageLedger, UsageLedgerOptions};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, append, names_in, read, write};

const RUN: &str = "run_1";

fn ledger_with(dir: &TempDir, flag: Option<&'static str>) -> UsageLedger {
    let clock = FakeClock::at(date::parse("2026-12-31T23:59:59.000Z").unwrap());
    let options = UsageLedgerOptions {
        clock: Some(Rc::new(clock)),
        env: Some(Rc::new(move |name| {
            flag.filter(|_| name == "ORRERY_INCUBATING").map(str::to_owned)
        })),
        ..Default::default()
    };
    UsageLedger::new(dir.path(), options)
}

fn ledger(dir: &TempDir) -> UsageLedger {
    ledger_with(dir, Some("usage-ledger"))
}

fn everything() -> UsageWindow {
    UsageWindow::default()
}

/// The type and the payload of an event.
type Said = (&'static str, Json);

fn created() -> Said {
    let workspace = json!({ "hostId": "local", "cwd": "/w", "repo": "acme/app" });
    let created = json!({ "workflowId": "build", "workflowVersion": "1", "workspace": workspace, "vars": {} });
    ("run.created", created)
}

fn scheduled(step: &str, node: &str) -> Said {
    let scheduled = json!({ "stepRunId": step, "nodeId": node, "nodeType": "agent", "attempt": 1 });
    ("step.scheduled", scheduled)
}

fn opened(session: &str) -> Said {
    let opened = json!({
        "stepRunId": "s", "sessionId": session, "agentId": "claude", "hostId": "local", "cwd": "/w", "model": "opus",
    });
    ("agent.session.opened", opened)
}

fn forked(session: &str, from: &str) -> Said {
    let (kind, mut payload) = opened(session);
    payload["fork"] = json!({ "fromStepRunId": "s", "fromSessionId": from, "point": "end" });
    (kind, payload)
}

fn turn(session: &str) -> Said {
    let turn = json!({
        "stepRunId": "s", "sessionId": session, "promptHash": "h", "promptPreview": "the secret prompt", "followUp": 0,
    });
    ("agent.turn.started", turn)
}

fn said(session: &str, usd: Option<f64>, input: Option<i64>) -> Said {
    let mut update = json!({ "kind": "usage_update" });
    if let Some(amount) = usd {
        update["cost"] = json!({ "amount": amount, "currency": "USD" });
    }
    if let Some(input) = input {
        update["tokens"] = json!({ "input": input, "cachedInput": 0, "output": input / 10 });
    }
    let update = json!({ "stepRunId": "s", "sessionId": session, "update": update });
    ("agent.update", update)
}

fn log(events: impl IntoIterator<Item = Said>) -> Vec<OrreryEvent> {
    let start = date::parse("2026-12-01T00:00:00.000Z").unwrap();
    let event = |(seq, (kind, payload)): (usize, Said)| {
        let seq = seq as i64;
        from_value(json!({
            "id": format!("e{seq}"),
            "seq": seq,
            "runId": RUN,
            "at": date::to_iso_string(start + seq * 60_000),
            "type": kind,
            "payload": payload,
        }))
        .unwrap()
    };
    events.into_iter().enumerate().map(event).collect()
}

fn entries_of(events: impl IntoIterator<Item = Said>) -> Vec<Json> {
    let all = [created(), scheduled("s", "plan")].into_iter().chain(events);
    run_usage_entries(&log(all)).iter().map(to_value).collect()
}

mod run_usage_entries_ {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn gives_each_turn_how_far_the_sessions_totals_rose_and_names_no_prompt() {
        let entries = entries_of([
            opened("a"),
            turn("a"),
            said("a", Some(1.0), Some(100)),
            turn("a"),
            said("a", Some(1.5), Some(250)),
            said("a", Some(3.0), Some(300)),
        ]);
        assert_eq!(entries.len(), 2);
        let first = json!({
            "id": "run_1#3",
            "at": "2026-12-01T00:03:00.000Z",
            "observedAt": "2026-12-01T00:04:00.000Z",
            "throughSeq": 7,
            "runId": RUN,
            "workflowId": "build",
            "stepRunId": "s",
            "nodeId": "plan",
            "sessionId": "a",
            "agentId": "claude",
            "hostId": "local",
            "model": "opus",
            "project": "acme/app",
            "tokens": { "state": "reported", "input": 100, "cachedInput": 0, "output": 10 },
            "cost": { "state": "estimated", "costs": [{ "currency": "USD", "amount": 1 }], "method": "agent" },
        });
        // As text: the amount is written as JavaScript writes it, and the fields stand in the schema's order.
        let text = |value: &Json| orrery_js::json::stringify(value);
        assert_eq!(text(&entries[0]), text(&first));
        assert_eq!(entries[1]["tokens"]["input"], json!(200));
        assert_eq!(entries[1]["tokens"]["output"], json!(20));
        assert_eq!(entries[1]["cost"]["costs"][0]["amount"], json!(2));
    }

    #[test]
    fn keeps_an_interrupted_turn_unknown_and_carries_it_once_the_session_reports_again() {
        let interrupted = || [opened("a"), turn("a"), said("a", Some(1.0), Some(100)), turn("a")];
        let unknown = json!({ "state": "unknown", "reason": "not-reported" });
        let entries = entries_of(interrupted());
        assert_eq!((&entries[1]["tokens"], &entries[1]["cost"]), (&unknown, &unknown));

        let later = entries_of(
            interrupted()
                .into_iter()
                .chain([turn("a"), said("a", Some(4.0), Some(400))]),
        );
        let carried = json!({ "state": "carried", "to": later[2]["id"] });
        assert_eq!((&later[1]["tokens"], &later[1]["cost"]), (&carried, &carried));
        assert_eq!(later[2]["tokens"]["input"], json!(300));
        assert_eq!(later[2]["cost"]["costs"][0]["amount"], json!(3));
        // In the sums of a window or group that has only the first of the two, it is said to be elsewhere.
        let first: Vec<UsageEntry> = later[..2]
            .iter()
            .map(|entry| from_value(entry.clone()).unwrap())
            .collect();
        let total = summarize_usage(&first, &everything(), None).total;
        let tokens = (
            total.tokens.input,
            total.tokens.reported,
            total.tokens.carried,
            total.tokens.unknown,
        );
        assert_eq!((total.turns, tokens), (2, (100, 1, 1, 0)));
        assert_eq!(
            (total.cost.estimated_turns, total.cost.carried, total.cost.unknown),
            (1, 1, 0)
        );
        // A crashed turn's zeroed totals are not a report.
        let zeroed = entries_of(interrupted().into_iter().chain([said("a", Some(0.0), Some(0))]));
        assert_eq!((&zeroed[1]["tokens"], &zeroed[1]["cost"]), (&unknown, &unknown));
    }

    #[test]
    fn keeps_the_two_figures_apart_tokens_without_a_cost_and_a_lower_bound() {
        let (kind, mut update) = said("a", None, Some(100));
        update["update"]["tokens"]["partial"] = json!(true);
        let entries = entries_of([opened("a"), turn("a"), (kind, update)]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["tokens"]["state"], json!("reported"));
        assert_eq!(entries[0]["tokens"]["partial"], json!(true));
        assert_eq!(
            entries[0]["cost"],
            json!({ "state": "unknown", "reason": "not-reported" })
        );
    }

    #[test]
    fn leaves_a_fork_whose_own_part_is_not_settled_unknown_and_says_why() {
        let entries = entries_of([
            opened("a"),
            turn("a"),
            forked("f", "a"),
            turn("f"),
            said("f", Some(5.0), Some(500)),
        ]);
        let unsettled = json!({ "state": "unknown", "reason": "fork-unsettled" });
        assert_eq!((&entries[1]["tokens"], &entries[1]["cost"]), (&unsettled, &unsettled));
    }

    #[test]
    fn puts_no_turn_down_to_a_model_after_the_model_was_switched() {
        let switched = json!({ "stepRunId": "s", "sessionId": "a", "control": "model", "record": "model switched" });
        let entries = entries_of([
            opened("a"),
            turn("a"),
            said("a", Some(1.0), None),
            ("agent.session.controlled", switched),
            turn("a"),
            said("a", Some(2.0), None),
        ]);
        assert_eq!(entries[0]["model"], json!("opus"));
        assert_eq!(entries[1].get("model"), None);
        assert_eq!(entries[1]["cost"]["costs"][0]["amount"], json!(1));
    }

    #[test]
    fn is_read_through_the_last_event_of_its_own_session_that_can_change_a_figure() {
        let events = || {
            [
                opened("a"),
                turn("a"),
                said("a", Some(1.0), None),
                opened("b"),
                turn("b"),
            ]
        };
        let through = |entries: Vec<Json>| -> Vec<i64> {
            entries
                .iter()
                .map(|entry| entry["throughSeq"].as_i64().unwrap())
                .collect()
        };
        assert_eq!(through(entries_of(events())), [4, 6]);
        let more = events().into_iter().chain([turn("a"), said("b", Some(2.0), None)]);
        assert_eq!(through(entries_of(more)), [7, 8, 7]);
    }

    #[test]
    fn adds_up_to_the_runs_own_figure() {
        let events = log([
            created(),
            opened("a"),
            turn("a"),
            said("a", Some(1.0), Some(100)),
            turn("a"),
            forked("f", "a"),
            turn("f"),
            said("f", Some(2.0), Some(150)),
            turn("a"),
            said("a", Some(2.5), Some(300)),
            opened("b"),
            turn("b"),
            said("b", None, Some(40)),
        ]);
        let mut fold = RunUsageFold::default();
        for event in &events {
            fold.add(event);
        }
        let (run, entries) = (fold.spend(), run_usage_entries(&events));
        let total = summarize_usage(&entries, &everything(), None).total;
        assert_eq!(total.cost.estimated, run.costs);
        let tokens = run.tokens.unwrap();
        assert_eq!((total.tokens.input, total.tokens.output), (tokens.input, tokens.output));
    }
}

/// A turn that reported, with `more` in place of its own fields.
fn entry(more: Json) -> UsageEntry {
    let mut entry = entries_of([opened("a"), turn("a"), said("a", Some(1.0), Some(100))]).remove(0);
    for (name, value) in more.as_object().unwrap() {
        entry[name] = value.clone();
    }
    USAGE_ENTRY_SCHEMA.read(&entry).unwrap()
}

fn base() -> UsageEntry {
    entry(json!({}))
}

#[tokio::test(flavor = "local")]
async fn records_a_run_once_however_often_it_is_read_and_a_late_report_as_a_traceable_correction() {
    let dir = TempDir::new();
    let ledger = ledger(&dir);
    let events = Rc::new(InMemoryEventStore::default());
    let add = async |said: Said| {
        let event = log([said]).remove(0);
        let input = OrreryEventInput::new(event.run_id, event.payload);
        events.append(input).await.unwrap();
    };
    for event in [created(), opened("a"), turn("a")] {
        add(event).await;
    }
    assert_eq!(ledger.record_run(events.clone(), RUN).await.unwrap(), 1);
    assert_eq!(ledger.record_run(events.clone(), RUN).await.unwrap(), 0);
    add(said("a", Some(1.0), Some(100))).await;
    let (one, other) = join(
        ledger.record_run(events.clone(), RUN),
        ledger.record_run(events.clone(), RUN),
    )
    .await;
    assert_eq!(one.unwrap() + other.unwrap(), 1);

    let entries = ledger.entries(&everything()).await.unwrap();
    assert_eq!(entries.len(), 1);
    let total = summarize_usage(&entries, &everything(), None).total;
    assert_eq!((total.turns, total.tokens.input, total.tokens.unknown), (1, 100, 0));
    let history = ledger.history(&entries[0].id, &entries[0].at).await.unwrap();
    let history: Vec<_> = history
        .iter()
        .map(|record| (record.revision, record.entry.tokens.state()))
        .collect();
    assert_eq!(history, [(1, "unknown"), (2, "reported")]);
}

#[tokio::test(flavor = "local")]
async fn keeps_an_actual_charge_over_an_estimate_read_again_and_never_goes_back_to_an_older_reading() {
    let dir = TempDir::new();
    let ledger = ledger(&dir);
    let record = async |more: Json| ledger.record(&[entry(more)]).await.unwrap();
    record(json!({})).await;
    let actual = json!({ "state": "actual", "costs": [{ "currency": "USD", "amount": 0.8 }] });
    assert_eq!(record(json!({ "cost": actual })).await, 1);
    assert_eq!(record(json!({ "throughSeq": 120 })).await, 0);
    let older = json!({ "throughSeq": 5, "tokens": { "state": "unknown", "reason": "not-reported" } });
    assert_eq!(record(older).await, 0);
    let entries = ledger.entries(&everything()).await.unwrap();
    let cost = summarize_usage(&entries, &everything(), None).total.cost;
    assert_eq!(cost.actual.into_iter().collect::<Vec<_>>(), [("USD".to_owned(), 0.8)]);
    assert!(cost.estimated.is_empty());
    assert_eq!((cost.actual_turns, cost.estimated_turns, cost.unknown), (1, 0, 0));
}

#[tokio::test(flavor = "local")]
async fn keeps_how_far_a_turn_was_read_when_its_figures_did_not_change_so_no_older_reading_replaces_it() {
    let dir = TempDir::new();
    let ledger = ledger(&dir);
    let read_to = |seq: i64| entry(json!({ "throughSeq": seq }));
    let other = |seq: i64| {
        let unknown = json!({ "state": "unknown", "reason": "not-reported" });
        entry(json!({ "throughSeq": seq, "tokens": unknown }))
    };
    assert_eq!(ledger.record(&[read_to(5)]).await.unwrap(), 1);
    assert_eq!(ledger.record(&[read_to(100)]).await.unwrap(), 0);
    // Another process, which fell behind.
    let behind = ledger_with(&dir, Some("usage-ledger"));
    assert_eq!(behind.record(&[other(75)]).await.unwrap(), 0);
    assert_eq!(ledger.entries(&everything()).await.unwrap(), [read_to(100)]);
    assert_eq!(ledger.record(&[read_to(100)]).await.unwrap(), 0);
    assert_eq!(ledger.record(&[other(101)]).await.unwrap(), 1);
    let history = ledger.history(&base().id, &base().at).await.unwrap();
    let history: Vec<_> = history
        .iter()
        .map(|record| (record.revision, record.entry.through_seq))
        .collect();
    assert_eq!(history, [(1, 5), (1, 100), (2, 101)]);
}

#[tokio::test(flavor = "local")]
async fn refuses_an_entry_that_is_not_of_the_turn_its_id_names_in_any_month_and_writes_nothing() {
    let dir = TempDir::new();
    let ledger = ledger(&dir);
    ledger.record(&[base()]).await.unwrap();
    let file = dir.join("usage/2026-12.jsonl");
    let before = read(&file);
    let other = || entry(json!({ "id": format!("{RUN}#9") }));
    let refused = |error: orrery_base::OrreryError| {
        assert!(error.is(ErrorCode::UsageInvalid), "{error:?}");
        error.details().map(to_value).unwrap()["field"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    for (field, value) in [
        ("at", "2027-01-01T00:00:00.000Z"),
        ("at", "2026-12-02T00:00:00.000Z"),
        ("workflowId", "other"),
        ("stepRunId", "other"),
        ("nodeId", "other"),
        ("sessionId", "other"),
        ("agentId", "other"),
        ("hostId", "other"),
        ("project", "other"),
        ("runId", "other"),
        ("id", "other"),
    ] {
        let mut more = json!({ "throughSeq": 200 });
        more[field] = json!(value);
        let error = ledger.record(&[other(), entry(more)]).await.unwrap_err();
        assert_eq!(refused(error), if field == "id" { "runId" } else { field });
    }
    // Nor twice at once, before either is written.
    let january = || entry(json!({ "id": format!("{RUN}#9"), "at": "2027-01-01T00:00:00.000Z" }));
    let error = ledger.record(&[other(), january()]).await.unwrap_err();
    assert_eq!(refused(error), "at");
    let again = ledger_with(&dir, Some("usage-ledger"));
    let (here, there) = ([other()], [january()]);
    let (one, two) = join(ledger.record(&here), again.record(&there)).await;
    assert!(one.is_ok() != two.is_ok());
    assert_eq!(ledger.entries(&everything()).await.unwrap().len(), 2);
    assert!(read(&file).starts_with(&before));
}

#[tokio::test(flavor = "local")]
async fn has_a_receipt_for_how_far_a_run_was_read_which_holds_only_for_that_log_and_with_all_its_records() {
    let dir = TempDir::new();
    let ledger = ledger(&dir);
    let add = async |events: &InMemoryEventStore, said: Said| {
        let event = log([said]).remove(0);
        let input = OrreryEventInput::new(event.run_id, event.payload);
        events.append(input).await.unwrap();
    };
    let recorded = async |events: &InMemoryEventStore| {
        let receipts = ledger.receipts().await.unwrap();
        let Some(receipt) = receipts.get(RUN) else {
            return false;
        };
        ledger.recorded(events, receipt).await.unwrap()
    };
    let events = Rc::new(InMemoryEventStore::default());
    let none = ledger.record_run(events.clone(), RUN).await.unwrap_err();
    assert!(none.is(ErrorCode::RunNotFound), "{none:?}");
    // A run no agent has worked in uses nothing, and that is known too.
    add(&events, created()).await;
    assert_eq!(ledger.record_run(events.clone(), RUN).await.unwrap(), 0);
    let receipt = ledger.receipts().await.unwrap().remove(RUN).unwrap();
    assert_eq!((receipt.seq, receipt.digest), (0, sha256_bytes(b"")));
    assert!(recorded(&events).await);
    add(&events, opened("a")).await;
    add(&events, turn("a")).await;
    assert!(!recorded(&events).await);
    ledger.record_run(events.clone(), RUN).await.unwrap();
    // What no entry is made from changes nothing.
    add(&events, ("run.completed", json!({ "outcome": "success" }))).await;
    assert!(recorded(&events).await);
    let file = dir.join("usage/runs.jsonl");
    let receipts = read(&file);
    ledger.record_run(events.clone(), RUN).await.unwrap();
    assert_eq!(read(&file), receipts);
    add(&events, said("a", Some(1.0), Some(100))).await;
    assert!(!recorded(&events).await);
    ledger.record_run(events.clone(), RUN).await.unwrap();
    assert!(recorded(&events).await);

    // A log that took the place of this one, just as long.
    let other = Rc::new(InMemoryEventStore::default());
    for event in [
        created(),
        opened("a"),
        turn("a"),
        turn("a"),
        said("a", Some(2.0), Some(200)),
    ] {
        add(&other, event).await;
    }
    assert!(!recorded(&other).await);
    let month = names_in(&dir.join("usage"))
        .into_iter()
        .find(|name| name.ends_with(".jsonl") && name != "runs.jsonl");
    let month = dir.join(&format!("usage/{}", month.unwrap()));
    let all = read(&month);
    let refused = async |log: &Rc<InMemoryEventStore>| {
        let error = ledger.record_run(log.clone(), RUN).await.unwrap_err();
        assert!(error.is(ErrorCode::UsageInvalid), "{error:?}");
        assert_eq!(error.details().map(to_value), Some(json!({ "runId": RUN })));
    };
    refused(&other).await;
    // Nor with no receipt to tell it by: a log with no turn, one that ends before the turn was last read.
    let away = dir.join("usage/runs.jsonl.away");
    std::fs::rename(&file, &away).unwrap();
    let shorter = Rc::new(InMemoryEventStore::default());
    add(&shorter, created()).await;
    refused(&shorter).await;
    add(&shorter, opened("a")).await;
    add(&shorter, turn("a")).await;
    refused(&shorter).await;
    std::fs::rename(&away, &file).unwrap();
    assert_eq!(read(&month), all);
    assert!(recorded(&events).await);
    // A row nobody read from the log, in the place of one that was.
    let held = ledger.entries(&UsageWindow::default()).await.unwrap().remove(0);
    let mut more = to_value(&held);
    more["tokens"] = json!({ "state": "reported", "input": 7, "cachedInput": 0, "output": 7 });
    ledger.record(&[USAGE_ENTRY_SCHEMA.read(&more).unwrap()]).await.unwrap();
    assert!(!recorded(&events).await);
    ledger.record_run(events.clone(), RUN).await.unwrap();
    assert!(recorded(&events).await);
    let again = ledger.entries(&UsageWindow::default()).await.unwrap().remove(0);
    assert_eq!(to_value(&again)["tokens"], to_value(&held)["tokens"]);
    // A month that was moved away, or a part of it.
    let first = read(&month).split_inclusive('\n').next().unwrap().to_owned();
    write(&month, first);
    assert!(!recorded(&events).await);
    std::fs::remove_file(&month).unwrap();
    assert!(!recorded(&events).await);
    ledger.record_run(events.clone(), RUN).await.unwrap();
    assert!(recorded(&events).await);

    append(&file, r#"{"v":1,"run"#);
    assert!(recorded(&events).await);
    append(&file, "\n");
    let damaged = ledger.receipts().await.unwrap_err();
    assert!(damaged.is(ErrorCode::UsageInvalid), "{damaged:?}");
    let details = damaged.details().map(to_value).unwrap();
    assert!(details["line"].is_i64() && details.get("month").is_none(), "{details}");
}

/// Takes the ledger's lock away when it is asked for the time the `lose_at`th time: under both locks, after
/// the ledger was searched for the turns and before a write.
struct Losing {
    lock: String,
    asked: Cell<usize>,
    lose_at: Cell<usize>,
}

impl Clock for Losing {
    fn now(&self) -> i64 {
        self.asked.set(self.asked.get() + 1);
        if self.asked.get() == self.lose_at.get() {
            for token in std::fs::read_dir(&self.lock).unwrap() {
                std::fs::remove_file(token.unwrap().path()).unwrap();
            }
        }
        date::parse("2027-01-02T00:00:00.000Z").unwrap()
    }
}

#[tokio::test(flavor = "local")]
async fn writes_nothing_more_once_the_ledgers_lock_is_anothers_though_it_holds_the_months_own() {
    let dir = TempDir::new();
    let lock = dir.join("usage/record.lock");
    let clock = Rc::new(Losing {
        lock: lock.clone(),
        asked: Cell::default(),
        lose_at: Cell::default(),
    });
    let options = UsageLedgerOptions {
        clock: Some(clock.clone()),
        env: Some(Rc::new(|name| {
            (name == "ORRERY_INCUBATING").then(|| "usage-ledger".to_owned())
        })),
        ..Default::default()
    };
    let ledger = UsageLedger::new(dir.path(), options);
    ledger.record(&[base()]).await.unwrap();
    let file = dir.join("usage/2026-12.jsonl");
    append(&file, r#"{"v":1,"revi"#);
    let before = read(&file);
    let batch = [
        entry(json!({ "id": "run_1#8" })),
        entry(json!({ "id": "run_1#9", "at": "2027-01-01T00:00:00.000Z" })),
    ];
    let lost = async |lose_at: usize| {
        clock.lose_at.set(clock.asked.get() + lose_at);
        let error = ledger.record(&batch).await.unwrap_err();
        assert!(error.is(ErrorCode::StoreLockLost), "{error:?}");
        assert_eq!(error.details().map(to_value), Some(json!({ "path": lock })));
        let _ = std::fs::remove_dir_all(&lock);
    };

    lost(1).await;
    assert_eq!(read(&file), before);
    // Between two months: the first stands, and the second is not written.
    lost(2).await;
    let entries = ledger.entries(&everything()).await.unwrap();
    let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(ids, [base().id.as_str(), "run_1#8"]);
    // Recorded again, the rest follows.
    assert_eq!(ledger.record(&batch).await.unwrap(), 1);
}

#[tokio::test(flavor = "local")]
async fn sums_a_window_by_its_first_and_last_instant_across_months_by_group() {
    let dir = TempDir::new();
    let ledger = ledger(&dir);
    let unknown = json!({ "state": "unknown", "reason": "not-reported" });
    let recorded = [
        entry(json!({ "id": "run_1#1", "at": "2026-11-30T23:59:59.999Z" })),
        entry(json!({ "id": "run_1#2", "at": "2026-12-01T00:00:00.000Z", "agentId": "codex", "cost": unknown })),
        entry(json!({ "id": "run_1#3", "at": "2027-01-01T00:00:00.000Z", "account": "work" })),
    ];
    ledger.record(&recorded).await.unwrap();
    let mut files = names_in(&dir.join("usage"));
    files.retain(|name| name.ends_with(".jsonl"));
    assert_eq!(files, ["2026-11.jsonl", "2026-12.jsonl", "2027-01.jsonl"]);

    let december = UsageWindow {
        from: Some("2026-12-01T00:00:00.000Z".to_owned()),
        to: Some("2027-01-01T00:00:00.000Z".to_owned()),
    };
    let in_december = ledger.entries(&december).await.unwrap();
    assert_eq!(in_december, recorded[1..2]);
    let all = ledger.entries(&everything()).await.unwrap();
    let by_agent = summarize_usage(&all, &everything(), Some(UsageGroup::Agent));
    assert_eq!(by_agent.total.turns, 3);
    let groups: Vec<_> = by_agent
        .groups
        .iter()
        .map(|group| (group.key.as_deref(), group.totals.turns, group.totals.cost.unknown))
        .collect();
    assert_eq!(groups, [(Some("claude"), 2, 0), (Some("codex"), 1, 1)]);
    let turns_by = |by: UsageGroup| -> Vec<(Option<String>, i64)> {
        let groups = summarize_usage(&all, &everything(), Some(by)).groups.into_iter();
        groups.map(|group| (group.key, group.totals.turns)).collect()
    };
    // Turns that do not say are a group of their own, not left out.
    assert_eq!(turns_by(UsageGroup::Account), [(Some("work".to_owned()), 1), (None, 2)]);
    assert_eq!(turns_by(UsageGroup::Step), [(Some("build/plan".to_owned()), 3)]);
}

#[tokio::test(flavor = "local")]
async fn holds_no_prompt_drops_an_unfinished_last_line_and_refuses_a_damaged_file() {
    let dir = TempDir::new();
    let ledger = ledger(&dir);
    ledger.record(&[base()]).await.unwrap();
    let file = dir.join("usage/2026-12.jsonl");
    assert!(!read(&file).contains("secret"));
    append(&file, r#"{"v":1,"revi"#);
    assert_eq!(ledger.entries(&everything()).await.unwrap().len(), 1);
    ledger.record(&[entry(json!({ "id": "run_1#9" }))]).await.unwrap();
    assert_eq!(ledger.entries(&everything()).await.unwrap().len(), 2);
    write(&file, format!("not a record\n{}", read(&file)));
    let damaged = ledger.entries(&everything()).await.unwrap_err();
    assert!(damaged.is(ErrorCode::UsageInvalid), "{damaged:?}");
    assert_eq!(
        damaged.details().map(to_value),
        Some(json!({ "month": "2026-12", "line": 1 }))
    );
    let refused = ledger.record(&[base()]).await.unwrap_err();
    assert!(refused.is(ErrorCode::UsageInvalid), "{refused:?}");
}

#[tokio::test(flavor = "local")]
async fn does_nothing_while_its_flag_is_off_and_a_read_makes_no_directory() {
    let dir = TempDir::new();
    let off = ledger_with(&dir, None);
    let refused = off.record(&[base()]).await.unwrap_err();
    assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
    let refused = off.entries(&everything()).await.unwrap_err();
    assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
    assert_eq!(ledger(&dir).entries(&everything()).await.unwrap(), []);
    assert_eq!(names_in(dir.path()), <[String; 0]>::default());
}
