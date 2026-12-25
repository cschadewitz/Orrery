//! `runs.list` for the operations view (#340): its filters and `operations` facts, and what a row
//! says when a commit lands between the reads it is made of.
//!
//! From packages/daemon/test/operations-view.test.ts. That file's two tests of clients following a
//! perturbed stream are of `RunFollower`, which only a client runs.

use std::cell::Cell;
use std::collections::HashSet;
use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{FakeClock, Json, Result, Subscription, json};
use orrery_model::{OrreryEvent, OrreryEventInput, OrreryEventType, RunOutcome};
use orrery_protocol::{DisplayStatus, RunSummaryView, RunsGetParams, RunsListParams};
use orrery_reads::ReadModel;
use orrery_run::orchestrator::HeldRunLease;
use orrery_store::{EventFilter, EventListener, EventRange, EventStore, Lease, LeaseRequest};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::read_model::recorded;
use crate::support::{Kind, ReadOnly, event, event_store, stores_over};

/// The first hundred rows, narrowed by `with`.
async fn rows(reads: &ReadModel, with: RunsListParams) -> Vec<RunSummaryView> {
    let params = RunsListParams { limit: 100, ..with };
    reads.runs_list(&params, None).await.unwrap().runs
}

fn ids<'a>(rows: impl IntoIterator<Item = &'a RunSummaryView>) -> Vec<String> {
    rows.into_iter().map(|run| run.id.clone()).collect()
}

fn with_operations() -> RunsListParams {
    RunsListParams {
        operations: Some(true),
        ..RunsListParams::default()
    }
}

#[test]
fn filters_by_outcome_workflow_and_version_and_creation_time() {
    let store = recorded("runs");
    let filtered = |with| ids(&local(rows(&store.reads, with)));
    let all = local(rows(&store.reads, RunsListParams::default()));
    assert!(all.len() > 2);

    let failed = ids(all.iter().filter(|run| run.outcome == Some(RunOutcome::Failure)));
    assert!(!failed.is_empty());
    let of = |outcomes: &[RunOutcome]| RunsListParams {
        outcome: Some(outcomes.to_vec()),
        ..RunsListParams::default()
    };
    assert_eq!(filtered(of(&[RunOutcome::Failure])), failed);
    // Live runs have no outcome, so an outcome filter never matches them.
    assert_eq!(
        filtered(of(&[RunOutcome::Success, RunOutcome::Failure, RunOutcome::Cancelled])),
        ids(all.iter().filter(|run| run.outcome.is_some()))
    );

    let workflow = &all[0].workflow_id;
    let of_workflow = |version: Option<&str>| RunsListParams {
        workflow_id: Some(workflow.clone()),
        workflow_version: version.map(str::to_owned),
        ..RunsListParams::default()
    };
    assert_eq!(
        filtered(of_workflow(None)),
        ids(all.iter().filter(|run| run.workflow_id == *workflow))
    );
    assert_eq!(filtered(of_workflow(Some("no-such"))), Vec::<String>::new());

    // [from, to): a run created exactly at `to` is outside, one created at `from` inside.
    let pivot = &all[1].created_at;
    let from = RunsListParams {
        created_from: Some(pivot.clone()),
        ..RunsListParams::default()
    };
    let to = RunsListParams {
        created_to: Some(pivot.clone()),
        ..RunsListParams::default()
    };
    assert_eq!(filtered(from), ids(all.iter().filter(|run| run.created_at >= *pivot)));
    assert_eq!(filtered(to), ids(all.iter().filter(|run| run.created_at < *pivot)));
}

#[test]
fn adds_operations_facts_only_when_asked_with_facets_unavailable_rather_than_zero() {
    let store = recorded("runs");
    local(async {
        let plain = rows(&store.reads, RunsListParams::default()).await;
        assert!(plain.iter().all(|run| run.operations.is_none()));

        let listed = rows(&store.reads, with_operations()).await;
        // Same rows, same order, same fields - plus `operations`.
        let without: Vec<RunSummaryView> = listed
            .iter()
            .map(|run| RunSummaryView {
                operations: None,
                ..run.clone()
            })
            .collect();
        assert_eq!(without, plain);
        for row in &listed {
            let operations = row.operations.clone().unwrap();
            let log = store.events.read(&row.id).await.unwrap();
            let last = log.last().unwrap();
            assert_eq!(operations.last_seq, last.seq);
            assert_eq!(operations.last_activity_at, last.at);
            let unavailable = json!({ "state": "unavailable", "reason": "not-collected" });
            assert_eq!(
                orrery_js::json::to_value(&operations.facets),
                json!({ "host": unavailable, "usage": unavailable })
            );
            // The list's counts, read from step transitions, agree with the full projection's.
            let got = store.reads.runs_get(&asked(&row.id)).await.unwrap();
            let mut full = got.run.operations.unwrap();
            // Only `runs.get` reads what the agents spent (#1820); a run with children says so.
            let usage = full.usage.take().unwrap();
            assert_eq!(operations, full);
            let children: HashSet<&String> = got
                .steps
                .iter()
                .flat_map(|step| &step.children)
                .map(|child| &child.run_id)
                .collect();
            assert_eq!(usage.child_runs, children.len() as i64);
            assert_eq!(got.last_seq, operations.last_seq);
        }
        let of = |id: &str| {
            let row = listed.iter().find(|run| run.id == id).unwrap();
            row.operations.clone().unwrap()
        };
        let parent = of("run-parent");
        let owner = parent.owner.unwrap();
        assert_eq!((&*owner.holder, owner.lapsed), ("test-holder", false));
        assert!(parent.progress.attempts > 1);
        assert!(of("run-lost").owner.is_none());
    });
}

fn asked(run_id: &str) -> RunsGetParams {
    RunsGetParams {
        operations: Some(true),
        ..RunsGetParams::new(run_id.to_owned())
    }
}

/// A store that lets one event in right after it has answered a read.
struct CommitsAfter {
    events: Rc<dyn EventStore>,
    clock: FakeClock,
    late: OrreryEventInput,
    /// After the next read of a log or of a range of it.
    armed: Cell<bool>,
    /// After the next read of some types, which is what the listing pass makes.
    types_armed: Cell<bool>,
}

impl CommitsAfter {
    fn new(events: Rc<dyn EventStore>, clock: &FakeClock, late: OrreryEventInput) -> Rc<Self> {
        Rc::new(CommitsAfter {
            events,
            clock: clock.clone(),
            late,
            armed: Cell::new(false),
            types_armed: Cell::new(false),
        })
    }

    async fn after<T>(&self, answer: impl Future<Output = Result<T>>) -> Result<T> {
        let answer = answer.await?;
        if self.armed.take() {
            self.clock.advance(1_000);
            self.events.append(self.late.clone()).await?;
        }
        Ok(answer)
    }
}

#[async_trait(?Send)]
impl EventStore for CommitsAfter {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.events.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.after(self.events.read(run_id)).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        let answer = self.events.read_types(run_id, types).await?;
        if !self.types_armed.take() {
            return Ok(answer);
        }
        self.armed.set(true);
        self.after(async { Ok(answer) }).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.after(self.events.read_range(run_id, range)).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.events.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.events.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.events.subscribe(listener, filter)
    }
}

fn created() -> Json {
    let workspace = json!({ "hostId": "local", "cwd": "/work/orrery", "repo": "orrery", "branch": "main" });
    json!({ "workflowId": "wf", "workflowVersion": "1", "workspace": workspace, "vars": {} })
}

fn in_memory(clock: &FakeClock) -> Rc<dyn EventStore> {
    event_store(Kind::Memory, &TempWorkspace::new(), clock)
}

#[test]
fn anchors_a_row_and_its_operations_to_one_watermark_when_a_commit_lands_between_reads() {
    let clock = FakeClock::default();
    let events = in_memory(&clock);
    // The next read of the store lets a commit in right after it answers: the step completes.
    let completed = json!({ "stepRunId": "s", "result": { "artifactIds": [], "data": {} } });
    let store = CommitsAfter::new(events.clone(), &clock, event("r", "step.completed", completed));
    let reads = ReadModel::new(
        Rc::new(ReadOnly::over(stores_over(store.clone(), &clock), &clock)),
        None,
    );
    let scheduled = json!({ "stepRunId": "s", "nodeId": "n", "nodeType": "agent", "attempt": 1 });
    local(async {
        let mut watermark = 0;
        for (kind, payload) in [
            ("run.created", created()),
            ("run.started", json!({})),
            ("step.scheduled", scheduled),
            ("step.started", json!({ "stepRunId": "s", "inputArtifactIds": [] })),
        ] {
            clock.advance(1_000);
            watermark = events.append(event("r", kind, payload)).await.unwrap().seq;
        }

        // `runs.list`, a commit between the listing pass and the row's reads: the row is read again,
        // whole, at the newer watermark - never old counts under a new `lastSeq`.
        store.types_armed.set(true);
        let first = rows(&reads, with_operations()).await.remove(0).operations.unwrap();
        assert_eq!(first.last_seq, watermark + 1);
        let progress = &first.progress;
        assert_eq!((progress.attempts, progress.active, progress.completed), (1, 0, 1));

        // `runs.list`, a commit after the newest event is read and before the row's events are: the
        // row stops at that watermark rather than counting past it.
        store.armed.set(true);
        let second = rows(&reads, with_operations()).await.remove(0).operations.unwrap();
        assert!(!store.armed.get());
        assert_eq!((second.last_seq, second.progress.completed), (watermark + 1, 1));

        // `runs.get`: the commit lands after the projection is read, before its operations are.
        store.armed.set(true);
        let got = reads.runs_get(&asked("r")).await.unwrap();
        assert!(!store.armed.get());
        assert_eq!(got.last_seq, watermark + 2);
        let operations = got.run.operations.unwrap();
        assert_eq!(operations.last_seq, got.last_seq);
        assert_eq!((operations.progress.completed, operations.progress.active), (1, 0));
        let late = reads.runs_get(&asked("r")).await.unwrap();
        assert_eq!(late.last_seq, watermark + 3);
        assert_eq!(late.run.operations.unwrap().last_seq, late.last_seq);
    });
}

#[test]
fn keeps_the_plain_row_that_matched_when_the_run_leaves_the_filter_between_reads() {
    let clock = FakeClock::default();
    let events = in_memory(&clock);
    // The run finishes just after the listing pass has read it as running.
    let finished = event("r", "run.completed", json!({ "outcome": "success" }));
    let store = CommitsAfter::new(events.clone(), &clock, finished);
    let now = orrery_base::Clock::iso_now(&clock);
    let [resource, holder, host] = ["run:r", "h", "test"].map(str::to_owned);
    let lease = Lease::new(resource, holder, 1, host, now.clone(), now, 60_000);
    let orchestrator = ReadOnly {
        leases: vec![HeldRunLease {
            lease,
            run_id: "r".to_owned(),
            lapsed: false,
        }],
        ..ReadOnly::over(stores_over(store.clone(), &clock), &clock)
    };
    let reads = ReadModel::new(Rc::new(orchestrator), None);
    let running = || RunsListParams {
        status: Some(vec![DisplayStatus::Running]),
        ..with_operations()
    };
    local(async {
        for (kind, payload) in [("run.created", created()), ("run.started", json!({}))] {
            events.append(event("r", kind, payload)).await.unwrap();
        }
        store.types_armed.set(true);
        let page = rows(&reads, running()).await;
        assert!(!store.types_armed.get() && !store.armed.get());
        // Frozen: the row the filter matched, not a succeeded row under a `running` filter.
        assert_eq!(ids(&page), ["r"]);
        assert_eq!(page[0].status, DisplayStatus::Running);
        assert_eq!(page[0].operations, None);
        // Asked again, the filter itself no longer matches it.
        assert_eq!(rows(&reads, running()).await, []);
    });
}

/// A run that waits for a person at its gate, still going as far as its log says.
async fn at_a_gate(events: &Rc<dyn EventStore>) {
    let gate = json!({ "stepRunId": "s", "nodeId": "gate", "nodeType": "gate", "attempt": 1 });
    let waiting = json!({ "stepRunId": "s", "on": "human-input", "detail": "ask" });
    for (kind, payload) in [
        ("run.created", created()),
        ("run.started", json!({})),
        ("step.scheduled", gate),
        ("step.waiting", waiting),
    ] {
        events.append(event("r", kind, payload)).await.unwrap();
    }
}

async fn status_of(reads: &ReadModel) -> DisplayStatus {
    reads.runs_get(&asked("r")).await.unwrap().run.status
}

/// Not in the TypeScript, which reads the log and the leases once each. The memory benchmark, which
/// takes `stale` for the end of a run, met it with the Rust daemon.
#[test]
fn a_run_that_parks_between_the_read_of_its_log_and_of_its_lease_is_not_stale() {
    let clock = FakeClock::default();
    let events = in_memory(&clock);
    let parked = event("r", "run.paused", json!({ "reason": "human-input" }));
    let store = CommitsAfter::new(events.clone(), &clock, parked);
    // Whoever drove the run has given its lease back by the time that the leases are read.
    let reads = ReadModel::new(
        Rc::new(ReadOnly::over(stores_over(store.clone(), &clock), &clock)),
        None,
    );
    local(async {
        at_a_gate(&events).await;
        // Nobody drives it, and it has not parked: its process is gone.
        assert_eq!(status_of(&reads).await, DisplayStatus::Stale);

        store.armed.set(true);
        assert_eq!(status_of(&reads).await, DisplayStatus::Waiting);
        assert!(!store.armed.get());
        assert_eq!(status_of(&reads).await, DisplayStatus::Waiting);
    });
}

#[test]
fn a_run_that_was_taken_up_after_the_leases_were_listed_is_not_stale() {
    let clock = FakeClock::default();
    let events = in_memory(&clock);
    let stores = stores_over(events.clone(), &clock);
    let leases = stores.leases.clone();
    // The listing, which is made once for all the runs of a call, knows no lease.
    let reads = ReadModel::new(Rc::new(ReadOnly::over(stores, &clock)), None);
    let request = LeaseRequest {
        resource: "run:r".to_owned(),
        holder: "driver".to_owned(),
        ttl_ms: Some(60_000),
        note: None,
    };
    local(async {
        at_a_gate(&events).await;
        leases.acquire(request).await.unwrap();
        assert_eq!(status_of(&reads).await, DisplayStatus::Waiting);
        // A lease that has run out backs nothing.
        clock.advance(60_000);
        assert_eq!(status_of(&reads).await, DisplayStatus::Stale);
    });
}

#[test]
fn pages_concatenate_to_the_full_list_with_ties_broken_by_id() {
    let clock = FakeClock::default();
    let events = in_memory(&clock);
    let reads = ReadModel::new(
        Rc::new(ReadOnly::over(stores_over(events.clone(), &clock), &clock)),
        None,
    );
    local(async {
        // Six runs created at the same instant: only the id can order them.
        for id in ["run-c", "run-a", "run-f", "run-b", "run-e", "run-d"] {
            events.append(event(id, "run.created", created())).await.unwrap();
        }
        let full = ids(&rows(&reads, RunsListParams::default()).await);
        assert_eq!(full, ["run-f", "run-e", "run-d", "run-c", "run-b", "run-a"]);
        let mut paged = Vec::new();
        for offset in [0, 4] {
            let params = RunsListParams {
                limit: 4,
                offset,
                ..with_operations()
            };
            paged.extend(ids(&reads.runs_list(&params, None).await.unwrap().runs));
        }
        assert_eq!(paged, full);
    });
}
