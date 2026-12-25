//! In-process telemetry, as the engine reads a spool (#1123). From
//! packages/agents/test/claude-sdk-hook-1123.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{OrreryError, json};
use orrery_claude::tool_telemetry::InProcessHookTelemetry;
use orrery_contracts::agents::{HookTelemetryConsumer, HookTelemetryDrainReport, HookTelemetrySource};
use orrery_model::HookTelemetryLine;
use pretty_assertions::assert_eq;

use crate::support::run;

fn line(tool: &str) -> HookTelemetryLine {
    orrery_js::json::from_value(json!({
        "v": 1, "at": "1970-01-01T00:00:00.000Z", "tool": tool, "decision": "allow", "latencyMs": 1,
    }))
    .unwrap()
}

fn report(accepted: i64, rejected: i64, dropped: i64) -> HookTelemetryDrainReport {
    HookTelemetryDrainReport {
        accepted,
        rejected,
        dropped,
        refused: None,
    }
}

/// Keeps every line it is handed.
fn keeping() -> (HookTelemetryConsumer, Rc<RefCell<Vec<HookTelemetryLine>>>) {
    let got = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&got);
    let consumer: HookTelemetryConsumer = Rc::new(move |lines| {
        kept.borrow_mut().extend(lines);
        Box::pin(std::future::ready(Ok(())))
    });
    (consumer, got)
}

#[test]
fn hands_lines_to_the_consumer_on_drain_drops_them_with_none_attached_and_stops_at_finish() {
    run(async {
        let telemetry = InProcessHookTelemetry::default();
        telemetry.record(line("A"));
        assert_eq!(telemetry.drain().await, report(0, 0, 1));
        let (consumer, got) = keeping();
        telemetry.attach(consumer);
        telemetry.record(line("B"));
        telemetry.record(line("C"));
        assert_eq!(telemetry.drain().await, report(2, 0, 0));
        telemetry.record(line("D"));
        assert_eq!(telemetry.finish().await, report(1, 0, 0));
        telemetry.record(line("E"));
        // `finish`'s report, again.
        assert_eq!(telemetry.drain().await, report(1, 0, 0));
        let tools: Vec<_> = got.borrow().iter().map(|line| line.tool.clone()).collect();
        assert_eq!(tools, ["B", "C", "D"]);
    });
}

#[test]
fn rejects_a_line_that_is_not_a_v1_line_and_drops_a_drain_whose_consumer_fails() {
    run(async {
        let telemetry = InProcessHookTelemetry::default();
        telemetry.attach(Rc::new(|_| Box::pin(std::future::ready(Err(OrreryError::plain("no"))))));
        telemetry.record(HookTelemetryLine {
            latency_ms: -1.0,
            ..line("A")
        });
        telemetry.record(line("B"));
        assert_eq!(telemetry.drain().await, report(0, 1, 1));
    });
}

#[test]
fn settles_finish_in_time_with_a_consumer_that_never_answers_and_hands_it_nothing_after() {
    run(async {
        let telemetry = InProcessHookTelemetry::new(Duration::from_millis(100));
        let calls = Rc::new(Cell::new(0));
        let counted = Rc::clone(&calls);
        telemetry.attach(Rc::new(move |_| {
            counted.set(counted.get() + 1);
            Box::pin(std::future::pending())
        }));
        telemetry.record(line("A"));
        // The consumer takes A and never answers.
        let taking = telemetry.clone();
        tokio::task::spawn_local(async move { taking.drain().await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        telemetry.record(line("B"));
        let started = Instant::now();
        assert_eq!(
            telemetry.finish().await,
            HookTelemetryDrainReport {
                refused: Some("the consumer did not answer in time".to_owned()),
                ..report(0, 0, 2)
            }
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        telemetry.record(line("C"));
        telemetry.drain().await;
        assert_eq!(calls.get(), 1);
    });
}

#[test]
fn cuts_a_long_input_to_the_line_limit_as_the_hook_program_does() {
    run(async {
        let telemetry = InProcessHookTelemetry::default();
        let (consumer, got) = keeping();
        telemetry.attach(consumer);
        telemetry.record(HookTelemetryLine {
            input: Some(json!({ "file_path": "a", "content": "x".repeat(100_000) })),
            ..line("Write")
        });
        assert_eq!(telemetry.drain().await.accepted, 1);
        let input = got.borrow()[0].input.as_ref().unwrap().to_string();
        assert!(input.contains("left out"), "{input}");
    });
}
