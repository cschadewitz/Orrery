//! Stored records from a hook's lines, and the consumer that stores them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{FakeClock, LogLevel, OrreryError, json};
use orrery_contracts::agents::{HookTelemetryConsumer, HookTelemetryDrainReport, HookTelemetrySource};
use orrery_hooks::hook_telemetry_ingest::{
    AttachHookTelemetryOptions, HOOK_TELEMETRY_DRAIN_MS, TelemetryRecordOptions, attach_hook_telemetry,
    tool_telemetry_records,
};
use orrery_js::{date, string};
use orrery_model::{DiagnosticsRecord, HookTelemetryDecision, HookTelemetryLine, TOOL_TELEMETRY_LIMITS, TelemetryText};
use orrery_store::{InMemoryToolTelemetryStore, ToolTelemetryStore};
use orrery_testkit::{Lines, local, local_paused, settle};
use pretty_assertions::assert_eq;

use crate::fakes::{FakeStore, record_scope, redaction, scope};

pub const VALUE: &str = "ghp_telemetry-value-that-must-not-be-kept-42";

pub fn line() -> HookTelemetryLine {
    let command = format!(r#"curl -H "Authorization: {VALUE}" https://example.test"#);
    HookTelemetryLine {
        title: Some(command.clone()),
        input: Some(json!({ "command": command })),
        rule: Some("ask-network".to_owned()),
        ..HookTelemetryLine::new(
            "2026-11-23T10:00:00.000Z".to_owned(),
            "Bash".to_owned(),
            HookTelemetryDecision::Ask,
            7.0,
        )
    }
}

fn length(text: &TelemetryText) -> i64 {
    string::len(&text.text) as i64
}

#[test]
fn every_field_is_bounded_and_keeps_the_length_it_had() {
    let long = HookTelemetryLine {
        tool: "T".repeat(1000),
        title: Some("x".repeat(5000)),
        input: Some(json!({ "big": "y".repeat(5000) })),
        ..line()
    };
    let options = TelemetryRecordOptions {
        first_seq: 3,
        now: date::parse("2026-11-23T00:00:00.000Z").unwrap(),
        redact: &redaction(&[VALUE]),
    };
    let records = tool_telemetry_records(&[long], &record_scope("claude", Some("step_1")), &options);
    let [record] = &records[..] else { panic!("{records:?}") };
    let limits = TOOL_TELEMETRY_LIMITS;
    let (title, input) = (record.title.as_ref().unwrap(), record.input.as_ref().unwrap());
    assert_eq!(record.id, "sess_1:3");
    assert_eq!(record.tool.text, "T".repeat(limits.tool as usize));
    assert_eq!(record.tool.length, 1000);
    assert_eq!((length(title), title.length), (limits.title, 5000));
    assert_eq!(length(input), limits.input);
    assert!(input.length > 5000);
    assert_eq!(record.expires_at, "2026-11-24T00:00:00.000Z");
}

#[test]
fn a_secret_value_that_the_cut_would_split_is_redacted() {
    let padding = "p".repeat(TOOL_TELEMETRY_LIMITS.input as usize - 20);
    let split = HookTelemetryLine {
        input: Some(json!(format!("{padding}{VALUE}"))),
        ..line()
    };
    let options = TelemetryRecordOptions {
        first_seq: 0,
        now: date::now(),
        redact: &redaction(&[VALUE]),
    };
    let records = tool_telemetry_records(&[split], &record_scope("claude", Some("step_1")), &options);
    let input = records[0].input.as_ref().unwrap();
    assert!(!input.text.contains(&VALUE[..15]), "{}", input.text);
}

#[test]
fn a_secret_value_that_shows_only_once_encoded_is_redacted() {
    // The run knows the value as JSON writes it; the input holds it raw.
    let options = TelemetryRecordOptions {
        first_seq: 0,
        now: date::now(),
        redact: &redaction(&[r#"say \"hi\""#]),
    };
    let quoted = HookTelemetryLine {
        input: Some(json!({ "note": r#"say "hi" now"# })),
        ..line()
    };
    let records = tool_telemetry_records(&[quoted], &record_scope("claude", None), &options);
    let input = records[0].input.as_ref().unwrap();
    assert_eq!(input.text, r#"{"note":"[REDACTED] now"}"#);
    // The length is that of the encoded text before the second redaction.
    assert_eq!(input.length, 25);
}

#[test]
fn a_store_that_has_never_seen_the_run_takes_the_records() {
    local(async {
        let store = InMemoryToolTelemetryStore::new();
        let options = TelemetryRecordOptions {
            first_seq: 0,
            now: date::now(),
            redact: &redaction(&[VALUE]),
        };
        let records = tool_telemetry_records(&[line()], &record_scope("claude", Some("step_1")), &options);
        let records = records.into_iter().map(DiagnosticsRecord::from).collect();
        store.append(records).await.unwrap();
        assert_eq!(store.runs(None).await.unwrap(), ["run_1"]);
    });
}

/// A source whose lines the test hands to the consumer itself.
#[derive(Default)]
struct Source {
    consumer: RefCell<Option<HookTelemetryConsumer>>,
    drains: Cell<usize>,
}

impl Source {
    async fn give(&self, lines: usize) -> orrery_base::Result<()> {
        let consumer = self.consumer.borrow().clone().expect("a consumer");
        consumer(vec![line(); lines]).await
    }
}

#[async_trait(?Send)]
impl HookTelemetrySource for Source {
    fn attach(&self, consumer: HookTelemetryConsumer) {
        self.consumer.replace(Some(consumer));
    }
    async fn drain(&self) -> HookTelemetryDrainReport {
        self.drains.set(self.drains.get() + 1);
        HookTelemetryDrainReport::default()
    }
    async fn finish(&self) -> HookTelemetryDrainReport {
        HookTelemetryDrainReport::default()
    }
}

struct Attached {
    source: Rc<Source>,
    clock: FakeClock,
    log: Rc<Lines>,
    end: orrery_base::Subscription,
}

fn attach(store: Rc<dyn ToolTelemetryStore>) -> Attached {
    let (source, clock, log) = (Rc::new(Source::default()), FakeClock::new(), Lines::new());
    let end = attach_hook_telemetry(AttachHookTelemetryOptions {
        spool: source.clone(),
        store,
        scope: scope("claude"),
        redact: redaction(&[VALUE]),
        clock: Rc::new(clock.clone()),
        logger: log.clone(),
        interval_ms: None,
    });
    Attached {
        source,
        clock,
        log,
        end,
    }
}

#[test]
fn the_spool_is_drained_every_few_seconds_until_the_attachment_ends() {
    local_paused(async {
        let attached = attach(FakeStore::keeping());
        let pass = |ms| tokio::time::sleep(Duration::from_millis(ms));
        pass(HOOK_TELEMETRY_DRAIN_MS - 1).await;
        assert_eq!(attached.source.drains.get(), 0);
        pass(2).await;
        assert_eq!(attached.source.drains.get(), 1);
        pass(2 * HOOK_TELEMETRY_DRAIN_MS).await;
        assert_eq!(attached.source.drains.get(), 3);
        attached.end.end();
        pass(5 * HOOK_TELEMETRY_DRAIN_MS).await;
        assert_eq!(attached.source.drains.get(), 3);
    });
}

#[test]
fn a_batch_that_cannot_be_stored_is_dropped_and_said_and_the_next_goes_on_from_there() {
    local(async {
        let fails = Rc::new(Cell::new(true));
        let store = FakeStore::new({
            let fails = fails.clone();
            move || {
                let fails = fails.get();
                Box::pin(async move {
                    if fails {
                        Err(OrreryError::plain("disk full"))
                    } else {
                        Ok(())
                    }
                })
            }
        });
        let attached = attach(store.clone());
        // The spool counts the lines as dropped by this.
        assert_eq!(attached.source.give(2).await.unwrap_err().message(), "disk full");
        let said = attached.log.take();
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].level, LogLevel::Warn);
        assert_eq!(
            said[0].message,
            "tool telemetry could not be stored; the records are dropped"
        );
        assert_eq!(
            json!(said[0].fields),
            json!({ "sessionId": "sess_1", "records": 2, "error": "disk full" })
        );
        // Nothing was kept, so nothing is pruned.
        settle().await;
        assert!(store.prunes.borrow().is_empty());
        fails.set(false);
        attached.source.give(1).await.unwrap();
        assert_eq!(store.seqs(), [vec![0, 1], vec![2]]);
    });
}

#[test]
fn a_stores_expired_records_are_removed_at_most_once_an_hour_whatever_sessions_it_has() {
    local(async {
        let store = FakeStore::keeping();
        let (one, two) = (attach(store.clone()), attach(store.clone()));
        let start = one.clock.clone();
        let at = |clock: &FakeClock| orrery_base::Clock::now(clock);
        let first = at(&start);
        one.source.give(1).await.unwrap();
        two.clock.advance(60 * 60 * 1000 - 1);
        two.source.give(1).await.unwrap();
        settle().await;
        assert_eq!(*store.prunes.borrow(), [first]);
        two.clock.advance(1);
        two.source.give(1).await.unwrap();
        settle().await;
        assert_eq!(*store.prunes.borrow(), [first, first + 60 * 60 * 1000]);
        // A prune that fails is only said.
        let said = two.log.at(LogLevel::Warn);
        assert_eq!(said, ["expired tool telemetry could not be removed"]);
        // Another store has its own hour.
        let other = FakeStore::keeping();
        attach(other.clone()).source.give(1).await.unwrap();
        settle().await;
        assert_eq!(other.prunes.borrow().len(), 1);
    });
}
