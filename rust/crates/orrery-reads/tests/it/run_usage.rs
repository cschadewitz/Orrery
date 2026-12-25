//! What a run's agents reported spending (#1820): one figure per session, forks that carry their
//! source's total at the fork point, sessions that said nothing, a long persisted run read once
//! and then only from where the last read ended, and `runs.get` holding its own watermark.
//! From packages/daemon/test/run-usage-1820.test.ts.

use std::rc::Rc;

use futures_util::future::join_all;
use orrery_base::{FakeClock, Json, json};
use orrery_model::{OrreryEvent, OrreryEventInput};
use orrery_protocol::{RunsGetParams, RunsListParams};
use orrery_reads::ReadModel;
use orrery_reads::run_usage::{RunUsageFold, RunUsageReader};
use orrery_store::EventStore;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::support::{Kind, ReadOnly, Watched, event, event_store, stores_over};

const RUN: &str = "r";

fn opened(session: &str) -> OrreryEventInput {
    fork_opened(session, None)
}

fn fork_opened(session: &str, fork: Option<Json>) -> OrreryEventInput {
    let mut payload =
        json!({ "stepRunId": "s", "sessionId": session, "agentId": "claude", "hostId": "local", "cwd": "/work" });
    if let Some(fork) = fork {
        payload["fork"] = fork;
    }
    event(RUN, "agent.session.opened", payload)
}

fn turn(session: &str, step: &str) -> OrreryEventInput {
    let payload =
        json!({ "stepRunId": step, "sessionId": session, "promptHash": "h", "promptPreview": "p", "followUp": 0 });
    event(RUN, "agent.turn.started", payload)
}

fn cost_in(session: &str, amount: f64, step: &str, currency: &str) -> OrreryEventInput {
    let update = json!({ "kind": "usage_update", "cost": { "amount": amount, "currency": currency } });
    event(
        RUN,
        "agent.update",
        json!({ "stepRunId": step, "sessionId": session, "update": update }),
    )
}

fn cost(session: &str, amount: f64) -> OrreryEventInput {
    cost_in(session, amount, "s", "USD")
}

fn text(session: &str, text: &str) -> OrreryEventInput {
    let update = json!({ "kind": "agent_message_chunk", "text": text });
    event(
        RUN,
        "agent.update",
        json!({ "stepRunId": "s", "sessionId": session, "update": update }),
    )
}

/// `[costs, sessions, counted, child runs]`
fn fold(events: impl IntoIterator<Item = OrreryEventInput>) -> Json {
    let mut all = RunUsageFold::default();
    for (seq, input) in events.into_iter().enumerate() {
        all.add(&OrreryEvent {
            id: format!("e{seq}"),
            seq: seq as i64,
            run_id: input.run_id,
            at: "2026-03-01T09:00:00.000Z".to_owned(),
            payload: input.payload,
            execution_payload_ref: None,
            journal: None,
        });
    }
    let view = all.view(0);
    let costs: Vec<Json> = view
        .costs
        .iter()
        .map(|cost| json!([cost.currency, cost.amount]))
        .collect();
    json!([costs, view.sessions, view.counted, view.child_runs])
}

#[test]
fn counts_a_session_once_at_its_highest_running_total_and_sums_sessions() {
    let usage = fold([
        opened("a"),
        turn("a", "s"),
        cost("a", 0.25),
        cost("a", 0.5),
        opened("b"),
        turn("b", "s"),
        cost("b", 1.0),
    ]);
    assert_eq!(usage, json!([[["USD", 1.5]], 2, 2, 0]));
    // A crashed turn can end with a zeroed total; what was spent stays spent.
    assert_eq!(
        fold([turn("a", "s"), cost("a", 0.5), cost("a", 0.0)]),
        json!([[["USD", 0.5]], 1, 1, 0])
    );
}

#[test]
fn keeps_not_reported_apart_from_zero() {
    assert_eq!(fold([opened("a"), turn("a", "s")]), json!([[], 1, 0, 0]));
    assert_eq!(
        fold([opened("a"), turn("a", "s"), cost("a", 0.0)]),
        json!([[["USD", 0.0]], 1, 1, 0])
    );
    // A session that never took a turn had nothing to report.
    assert_eq!(fold([opened("a")]), json!([[], 0, 0, 0]));
}

#[test]
fn never_adds_two_currencies_together() {
    let usage = fold([
        turn("a", "s"),
        cost("a", 1.0),
        turn("b", "s"),
        cost_in("b", 2.0, "s", "EUR"),
    ]);
    assert_eq!(usage, json!([[["USD", 1.0], ["EUR", 2.0]], 2, 2, 0]));
}

mod a_fork {
    use super::*;
    use pretty_assertions::assert_eq;

    fn from(step: &str, point: Option<&str>) -> Json {
        let mut fork = json!({ "fromStepRunId": step, "fromSessionId": "a" });
        if let Some(point) = point {
            fork["point"] = point.into();
        }
        fork
    }

    fn review(amount: f64) -> OrreryEventInput {
        cost_in("f", amount, "review", "USD")
    }

    /// One session two steps used: planning had cost 1 when `build` began, and 2 when it ended.
    fn forked(fork: Json, events: impl IntoIterator<Item = OrreryEventInput>) -> Json {
        let source = [
            opened("a"),
            turn("a", "plan"),
            cost_in("a", 1.0, "plan", "USD"),
            turn("a", "build"),
            cost_in("a", 1.5, "build", "USD"),
            cost_in("a", 2.0, "build", "USD"),
            fork_opened("f", Some(fork)),
            turn("f", "review"),
        ];
        fold(source.into_iter().chain(events))
    }

    fn usd(usage: Json) -> f64 {
        assert_eq!(usage[0].as_array().map(Vec::len), Some(1), "{usage}");
        usage[0][0][1].as_f64().unwrap()
    }

    #[test]
    fn from_a_steps_start_takes_off_only_what_the_session_had_spent_by_then() {
        // 2 for the source, 0.5 of the fork's own.
        let usage = forked(from("build", Some("start")), [review(1.5)]);
        assert_eq!(usage, json!([[["USD", 2.5]], 2, 2, 0]));
    }

    #[test]
    fn from_a_steps_end_takes_off_what_the_session_had_spent_by_that_steps_end() {
        assert_eq!(usd(forked(from("build", Some("end")), [review(2.25)])), 2.25);
        // The end of the earlier step is not the end of the session.
        assert_eq!(usd(forked(from("plan", Some("end")), [review(1.25)])), 2.25);
    }

    #[test]
    fn grows_from_its_first_report_and_each_fork_of_one_source_is_its_own() {
        let at = || from("build", Some("start"));
        let usage = forked(
            at(),
            [
                review(1.25),
                review(3.0),
                fork_opened("g", Some(at())),
                turn("g", "test"),
                cost_in("g", 1.25, "test", "USD"),
            ],
        );
        assert_eq!(usd(usage), 2.0 + 2.0 + 0.25);
    }

    #[test]
    fn counts_whole_when_it_carried_nothing() {
        let start = || from("build", Some("start"));
        assert_eq!(usd(forked(start(), [review(0.25), review(3.0)])), 5.0);
        let mut empty = from("plan", Some("start"));
        empty["empty"] = true.into();
        assert_eq!(usd(forked(empty, [review(1.5)])), 3.5);
        // A crashed first turn's zero does not say it carried nothing.
        assert_eq!(usd(forked(start(), [review(0.0), review(1.5)])), 2.5);
    }

    #[test]
    fn is_left_out_and_said_to_be_when_what_it_carried_is_not_settled() {
        let left = json!([[["USD", 2.0]], 2, 1, 0]);
        // Past both the total at the fork point and the source's later one.
        assert_eq!(forked(from("build", Some("start")), [review(2.25)]), left);
        // The log does not say which end, or which step.
        assert_eq!(forked(from("build", None), [review(2.25)]), left);
        assert_eq!(forked(from("gone", Some("end")), [review(2.25)]), left);
        // The source's last turn before the fork point reported nothing.
        let usage = fold([
            opened("a"),
            turn("a", "plan"),
            fork_opened("f", Some(from("plan", Some("end")))),
            turn("f", "review"),
            review(1.0),
        ]);
        assert_eq!(usage, json!([[], 2, 0, 0]));
    }
}

/// A run with its first event, on one of the stores.
struct Run {
    events: Rc<Watched>,
    _dir: TempWorkspace,
}

impl Run {
    async fn new(kind: Kind) -> Self {
        let dir = TempWorkspace::new();
        let events = Watched::new(event_store(kind, &dir, &FakeClock::new()));
        let run = Run { events, _dir: dir };
        let workspace = json!({ "hostId": "local", "cwd": "/work", "repo": "orrery", "branch": "main" });
        let created = json!({ "workflowId": "wf", "workflowVersion": "1", "workspace": workspace, "vars": {} });
        run.append([event(RUN, "run.created", created)]).await;
        run
    }

    async fn append(&self, events: impl IntoIterator<Item = OrreryEventInput>) -> i64 {
        let mut last = -1;
        for input in events {
            last = self.events.append(input).await.unwrap().seq;
        }
        last
    }

    fn reader(&self, limit: usize) -> RunUsageReader {
        let events = self.events.clone();
        RunUsageReader::with_limit(
            Box::new(move |run_id, range| {
                let events = events.clone();
                Box::pin(async move { events.read_range(&run_id, range).await })
            }),
            limit,
        )
    }

    fn reads(&self) -> usize {
        self.events.ranges.borrow().len()
    }
}

/// The amount of the one cost, or `None` when there is no usage view.
async fn figure(reader: &RunUsageReader, seq: i64) -> Option<f64> {
    let view = reader.read(RUN, seq, 0).await.unwrap()?;
    assert_eq!(view.costs.len(), 1);
    Some(view.costs[0].amount)
}

async fn never_brings_back_output(kind: Kind) {
    let run = Run::new(kind).await;
    run.append([opened("a"), turn("a", "s")]).await;
    // Output that quotes a cost is still output.
    for i in 0..400 {
        let quoted = format!(r#"{{"cost":{{"amount":{i},"currency":"USD"}}}} {}"#, "x".repeat(200));
        run.append([text("a", &quoted)]).await;
    }
    let mut last = run.append([cost("a", 0.5)]).await;
    let reader = run.reader(10_000);
    assert_eq!(figure(&reader, last).await, Some(0.5));
    let kinds: Vec<&str> = run.events.ranges.borrow()[0]
        .2
        .iter()
        .map(|event| event.event_type().as_str())
        .collect();
    assert_eq!(kinds, ["agent.session.opened", "agent.turn.started", "agent.update"]);

    // Nothing new: nothing read.
    figure(&reader, last).await;
    assert_eq!(run.reads(), 1);

    let seen = last;
    for _ in 0..50 {
        run.append([text("a", "more")]).await;
    }
    last = run.append([cost("a", 0.75)]).await;
    assert_eq!(figure(&reader, last).await, Some(0.75));
    {
        let ranges = run.events.ranges.borrow();
        let (_, range, got) = &ranges[1];
        assert_eq!((range.since, range.before), (Some(seen), Some(last + 1)));
        assert_eq!(got.iter().map(|event| event.seq).collect::<Vec<_>>(), [last]);
    }

    // A snapshot from before is answered as of then, and does not disturb what is kept.
    assert_eq!(figure(&reader, seen).await, Some(0.5));
    assert_eq!(figure(&reader, last).await, Some(0.75));
    assert_eq!(run.reads(), 3);
}

#[test]
fn never_brings_back_output_of_a_long_run_and_after_the_first_read_only_what_is_new() {
    local(async {
        never_brings_back_output(Kind::Memory).await;
        never_brings_back_output(Kind::File).await;
    });
}

#[test]
fn gives_concurrent_reads_of_one_run_the_figure_of_their_own_watermark() {
    local(async {
        for kind in [Kind::Memory, Kind::File] {
            let run = Run::new(kind).await;
            let first = run.append([turn("a", "s"), cost("a", 1.0)]).await;
            let second = run.append([cost("a", 2.0)]).await;
            let reader = run.reader(10_000);
            let amounts = join_all([first, second, first, second].map(|seq| figure(&reader, seq))).await;
            assert_eq!(amounts, [Some(1.0), Some(2.0), Some(1.0), Some(2.0)]);
        }
    });
}

async fn holds_one_limit(kind: Kind) {
    let run = Run::new(kind).await;
    run.append([turn("a", "s")]).await;
    let mut seqs = Vec::new();
    // Output between the reports, so a watermark is not always a usage event.
    for amount in [1.0, 2.0, 3.0, 4.0, 5.0] {
        seqs.push(run.append([cost("a", amount)]).await);
        seqs.push(run.append([text("a", "output")]).await);
    }
    let last = *seqs.last().unwrap();
    // The turn and three reports fit; the report of 4 is the first past the limit.
    let want: Vec<Option<f64>> = [1, 1, 2, 2, 3, 3, 0, 0, 0, 0]
        .map(|amount| (amount > 0).then_some(f64::from(amount)))
        .to_vec();

    let warm = run.reader(4);
    let mut gradual = Vec::new();
    for seq in &seqs {
        gradual.push(figure(&warm, *seq).await);
    }
    assert_eq!(gradual, want);
    for (seq, want) in seqs.iter().zip(&want) {
        assert_eq!(figure(&run.reader(4), *seq).await, *want);
    }

    // Overflow first, from nothing and from a kept fold; then every smaller snapshot, in any order.
    for start in [vec![last], vec![seqs[0], last]] {
        let reader = run.reader(4);
        for seq in start {
            reader.read(RUN, seq, 0).await.unwrap();
        }
        for i in [5, 2, 4, 0, 7, 3] {
            assert_eq!(figure(&reader, seqs[i]).await, want[i]);
        }
        // Past the limit nothing is read again.
        let tried = run.reads();
        let more = run.append([cost("a", 9.0)]).await;
        assert_eq!(figure(&reader, more).await, None);
        assert_eq!(run.reads(), tried);
    }
}

#[test]
fn holds_one_limit_for_a_run_whether_read_cold_or_step_by_step_and_keeps_every_snapshot_before_it() {
    local(async {
        holds_one_limit(Kind::Memory).await;
        holds_one_limit(Kind::File).await;
    });
}

/// `runs.get` sends what was reported up to the snapshot's own watermark, and only when asked.
#[test]
fn runs_get_holds_its_own_watermark() {
    local(async {
        let run = Run::new(Kind::Memory).await;
        run.append([
            event(RUN, "run.started", json!({})),
            event(
                RUN,
                "step.scheduled",
                json!({ "stepRunId": "s", "nodeId": "n", "nodeType": "agent", "attempt": 1 }),
            ),
            event(RUN, "step.started", json!({ "stepRunId": "s", "inputArtifactIds": [] })),
            opened("a"),
            turn("a", "s"),
            cost("a", 0.5),
        ])
        .await;
        let clock = FakeClock::new();
        let orchestrator = ReadOnly::over(stores_over(run.events.clone(), &clock), &clock);
        let reads = ReadModel::new(Rc::new(orchestrator), None);
        let mut params = RunsGetParams::new(RUN.to_owned());
        assert_eq!(reads.runs_get(&params).await.unwrap().run.operations, None);

        // More is spent after the projection is read and before the usage is.
        run.events.before_range.replace(Some(cost("a", 9.0)));
        params.operations = Some(true);
        let got = reads.runs_get(&params).await.unwrap();
        assert!(run.events.before_range.borrow().is_none());
        let operations = serde_json::to_value(got.run.operations.unwrap()).unwrap();
        assert_eq!(
            operations["usage"],
            json!({ "costs": [{ "currency": "USD", "amount": 0.5 }], "sessions": 1, "counted": 1, "childRuns": 0 })
        );
        // An older client's schema takes only this value here.
        assert_eq!(
            operations["facets"]["usage"],
            json!({ "state": "unavailable", "reason": "not-collected" })
        );

        // A list row leaves it out: it would have to read the agent output.
        let listed = reads
            .runs_list(
                &RunsListParams {
                    operations: Some(true),
                    limit: 10,
                    ..RunsListParams::default()
                },
                None,
            )
            .await
            .unwrap();
        let row = listed.runs[0].operations.as_ref().unwrap();
        assert!(row.usage.is_none());
    });
}
