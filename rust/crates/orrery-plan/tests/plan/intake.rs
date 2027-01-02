//! What the plan takes in goes on when whoever reported it has gone, as a promise does, and what a plugin's
//! signal extractor answers. The rest of the intake is in src/service/intake_tests.rs.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{OrreryError, Result};
use orrery_core::plan::PlanSignals;
use orrery_js::json::{Value, json};
use orrery_model::{Plan, RiskInput, RunOutcome, RunStatus, WorkItem, WorkItemStatus};
use orrery_plan::{ProjectedChanges, ProjectedWorkItem, SignalExtractor};
use orrery_run::run_context::WorkItemProjectionSink as _;
use orrery_store::DocumentStore;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

use crate::service::dispatch_state;
use crate::support::{Fixture, art_of, assert_like, make, make_over, pluck, run_of};

/// Said when a read has begun, and when it may be answered.
type Pause = (Rc<Notify>, Rc<Notify>);

/// Work items whose next read takes as long as a test wants.
struct Slow {
    inner: Rc<dyn DocumentStore<WorkItem>>,
    pause: Rc<RefCell<Option<Pause>>>,
}

impl Slow {
    async fn answer<T>(&self, answer: T) -> T {
        let pause = self.pause.take();
        if let Some((reached, go)) = pause {
            reached.notify_one();
            go.notified().await;
        }
        answer
    }
}

#[async_trait(?Send)]
impl DocumentStore<WorkItem> for Slow {
    async fn get(&self, id: &str) -> Result<Option<WorkItem>> {
        self.answer(self.inner.get(id).await).await
    }

    async fn put(&self, doc: WorkItem) -> Result<()> {
        self.inner.put(doc).await
    }

    async fn put_many(&self, docs: Vec<WorkItem>) -> Result<()> {
        self.inner.put_many(docs).await
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.inner.delete(id).await
    }

    async fn list(&self) -> Result<Vec<WorkItem>> {
        self.answer(()).await;
        self.inner.list().await
    }
}

struct Slowly {
    f: Fixture,
    pause: Rc<RefCell<Option<Pause>>>,
}

impl Slowly {
    fn new() -> Self {
        let pause = Rc::new(RefCell::new(None));
        let shared = pause.clone();
        let f = make_over(move |stores| {
            let inner = stores.work_items.clone();
            stores.work_items = Rc::new(Slow { inner, pause: shared });
        });
        Slowly { f, pause }
    }

    /// Start `work`, and let its caller go away while the next read of the work items is on its way.
    async fn abandon(&self, work: impl Future) {
        let pause = Pause::default();
        self.pause.replace(Some(pause.clone()));
        let (reached, go) = pause;
        tokio::select! {
            _ = work => panic!("done before its read was"),
            () = reached.notified() => {}
        }
        go.notify_one();
        orrery_testkit::settle().await;
    }

    /// A plan of `up`, and of `down` that waits for it.
    async fn pair(&self, key: &str) -> (Plan, Vec<WorkItem>) {
        let p = self.f.ensure(key, None).await;
        let input = json!({
            "requestId": "req_1",
            "items": [
                { "slug": format!("{key}-up"), "title": "Up" },
                { "slug": format!("{key}-down"), "title": "Down", "dependsOn": [format!("{key}-up")] },
            ],
        });
        let items = self.f.register(&p, input).await.items;
        (p, items)
    }

    async fn status(&self, item: &WorkItem) -> WorkItemStatus {
        self.f.stores.work_items.get(&item.id).await.unwrap().unwrap().status
    }

    async fn dependencies(&self, plan: &Plan) -> Vec<String> {
        pluck(&self.f.plan.snapshot(&plan.id).await.unwrap().dependencies, "status")
    }
}

#[test]
fn a_run_that_finished_reaches_the_plan_when_the_caller_is_gone() {
    local(async {
        let s = Slowly::new();
        let (p, items) = s.pair("one").await;
        let mut run = run_of("run_up", Some(&items[0]), "req_1");
        run.status = RunStatus::Completed;
        run.outcome = Some(RunOutcome::Success);
        s.abandon(s.f.plan.on_run_finished(&run)).await;
        assert_eq!(s.status(&items[0]).await, WorkItemStatus::Done);
        assert_eq!(s.dependencies(&p).await, ["satisfied"]);
    });
}

#[test]
fn a_projection_is_stored_and_journalled_when_the_caller_is_gone() {
    local(async {
        let s = Slowly::new();
        let (p, items) = s.pair("one").await;
        let children = json!([
            { "runId": "run_up", "workItemId": items[0].id, "status": "completed", "outcome": "success" },
        ]);
        let state = dispatch_state("step_1", children);
        let stores = &s.f.stores;
        s.abandon(
            s.f.plan
                .project(stores, &state, "2026-01-01T00:00:01.000Z", "run_program"),
        )
        .await;
        assert_eq!(s.status(&items[0]).await, WorkItemStatus::Done);
        assert_like(
            &s.f.journal(&p, Some("work-item.updated")).await,
            json!([{ "payload": { "workItemId": items[0].id, "changes": { "status": "done", "from": "pending" } } }]),
        );
        assert_eq!(s.dependencies(&p).await, ["satisfied"]);
    });
}

#[test]
fn every_plan_of_a_projection_is_evaluated_when_the_caller_is_gone() {
    local(async {
        let s = Slowly::new();
        let (one, of_one) = s.pair("one").await;
        let (two, of_two) = s.pair("two").await;
        let mut changes = Vec::new();
        for item in [&of_one[0], &of_two[0]] {
            let done = WorkItem {
                status: WorkItemStatus::Done,
                ..item.clone()
            };
            s.f.stores.work_items.put(done.clone()).await.unwrap();
            changes.push(ProjectedWorkItem {
                work_item: done,
                previous: WorkItemStatus::InProgress,
                changes: ProjectedChanges {
                    status: WorkItemStatus::Done,
                    run_id: None,
                    clears_deferral: false,
                },
            });
        }
        // Gone while the first of the two plans is read.
        s.abandon(s.f.plan.on_work_items_projected(&changes, Some("run_program")))
            .await;
        assert_eq!(s.dependencies(&one).await, ["satisfied"]);
        assert_eq!(s.dependencies(&two).await, ["satisfied"]);
    });
}

#[test]
fn an_artifact_reaches_the_plan_when_the_caller_is_gone() {
    local(async {
        let s = Slowly::new();
        let (p, items) = s.pair("one").await;
        let run = run_of("run_up", Some(&items[0]), "req_1");
        let spec = art_of("art_1", "spec", json!({ "risks": ["Flaky tests"] }), "run_up");
        s.abandon(s.f.plan.on_artifact_recorded(&run, &spec)).await;
        assert_like(&s.f.snapshot(&p).await["risks"], json!([{ "key": "flaky-tests" }]));
        let item = s.f.stores.work_items.get(&items[0].id).await.unwrap().unwrap();
        assert_eq!(item.produced["spec"], "art_1");
    });
}

fn risk(key: &str) -> PlanSignals {
    PlanSignals {
        risks: vec![RiskInput::new(key.to_owned(), key.to_owned())],
        issues: vec![format!("{key}: a guess")],
        ..PlanSignals::default()
    }
}

/// A plugin answers from another process, and its function may throw. The TypeScript calls it directly: what it
/// throws is the one issue of the intake, which then applied none of the artifact's signals.
#[test]
fn reads_what_the_extractors_of_plugins_answer_and_reports_one_that_fails() {
    local(async {
        let f = make();
        let p = f.ensure("k", None).await;
        let input = json!({ "requestId": "req_1", "items": [{ "slug": "api", "title": "API" }] });
        let api = f.register(&p, input).await.items.remove(0);
        let run = run_of("run_api", Some(&api), "req_1");
        let nothing: SignalExtractor = Rc::new(|_| Box::pin(async { Ok(None) }));
        let reviews: SignalExtractor = Rc::new(|artifact| {
            let blocking = artifact.data.get("blocking").and_then(Value::as_i64);
            Box::pin(async move {
                tokio::task::yield_now().await;
                Ok(blocking.map(|_| risk("review-blockers")))
            })
        });
        f.plan.add_signal_extractor(nothing);
        f.plan.add_signal_extractor(reviews);
        let review = art_of("art_1", "review", json!({ "blocking": 2, "risks": ["own"] }), "run_api");
        let issues = f.plan.on_artifact_recorded(&run, &review).await;
        assert_eq!(issues, ["review-blockers: a guess"]);
        let risks = async || f.plan.snapshot(&p.id).await.unwrap().risks;
        assert_eq!(pluck(&risks().await, "key"), ["own", "review-blockers"]);

        f.plan.add_signal_extractor(Rc::new(|_| {
            Box::pin(async { Err(OrreryError::plain("no such field")) })
        }));
        let next = art_of(
            "art_2",
            "plan",
            json!({ "blocking": 1, "risks": ["another"] }),
            "run_api",
        );
        let issues = f.plan.on_artifact_recorded(&run, &next).await;
        assert_eq!(issues, ["plan intake failed: no such field"]);
        assert_eq!(risks().await.len(), 2);
        // The artifact itself was recorded before its signals were read.
        let api = f.stores.work_items.get(&api.id).await.unwrap().unwrap();
        assert_eq!(api.produced["plan"], "art_2");
    });
}

#[test]
fn an_item_that_appears_while_a_schedule_is_made_is_seen_with_what_it_waits_for() {
    local(async {
        let Slowly { f, pause } = Slowly::new();
        let p = f.ensure("roadmap", Some("req_1")).await;
        let items = json!([{ "slug": "api", "title": "API", "dependsOn": ["external:core"] }]);
        f.register(&p, json!({ "requestId": "req_1", "items": items })).await;
        let before = f.plan.snapshot(&p.id).await.unwrap();
        let (item, dependency) = (before.items[0].clone(), before.dependencies[0].clone());
        f.stores.work_items.delete(&item.id).await.unwrap();
        f.stores.plan.dependencies.delete(&dependency.id).await.unwrap();

        let (reached, go) = Pause::default();
        pause.replace(Some((reached.clone(), go.clone())));
        let (schedule, ()) = futures_util::join!(f.schedule(&p), async {
            reached.notified().await;
            f.stores.plan.dependencies.put(dependency).await.unwrap();
            f.stores.work_items.put(item).await.unwrap();
            go.notify_one();
        });
        assert!(schedule.ready.is_empty());
        assert_eq!(schedule.waiting.len(), 1);
    });
}
