//! Artifact signal mutations drive reconciliation, even when the clock does not advance (#105). From
//! packages/engine/test/plan-artifact-intake.test.ts, whose spies are [`Probes`] here.

use std::cell::Cell;

use async_trait::async_trait;
use orrery_base::FakeClock;
use orrery_js::json::{self, json};
use orrery_js::regexp::RegExp;
use orrery_model::{Artifact, RunStatus};
use orrery_store::{Document, DocumentStore, memory_stores};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::*;

/// Counts what a test watches, and makes the next calls fail.
#[derive(Default)]
pub(super) struct Probes {
    reconciliations: Cell<usize>,
    snapshots: Cell<usize>,
    failing_snapshots: Cell<usize>,
    failing_appends: Cell<usize>,
}

fn fail_next(left: &Cell<usize>, message: &str) -> Result<()> {
    match left.get() {
        0 => Ok(()),
        count => {
            left.set(count - 1);
            Err(OrreryError::plain(message))
        }
    }
}

impl Probes {
    pub(super) fn reconcile(&self) {
        self.reconciliations.set(self.reconciliations.get() + 1);
    }

    pub(super) fn snapshot(&self) -> Result<()> {
        self.snapshots.set(self.snapshots.get() + 1);
        fail_next(&self.failing_snapshots, "transient snapshot failure")
    }

    pub(super) fn append(&self) -> Result<()> {
        fail_next(&self.failing_appends, "transient journal failure")
    }
}

/// A collection that counts what is written to it.
struct Counted<T> {
    inner: Rc<dyn DocumentStore<T>>,
    puts: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl<T: Document> DocumentStore<T> for Counted<T> {
    async fn get(&self, id: &str) -> Result<Option<T>> {
        self.inner.get(id).await
    }

    async fn put(&self, doc: T) -> Result<()> {
        self.puts.set(self.puts.get() + 1);
        self.inner.put(doc).await
    }

    async fn put_many(&self, docs: Vec<T>) -> Result<()> {
        self.puts.set(self.puts.get() + docs.len());
        self.inner.put_many(docs).await
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.inner.delete(id).await
    }

    async fn list(&self) -> Result<Vec<T>> {
        self.inner.list().await
    }
}

struct Fixture {
    clock: FakeClock,
    service: PlanService,
    plan: String,
    items: Vec<WorkItem>,
    source: SignalSource,
    /// Writes of risks, decisions and dependencies.
    puts: Rc<Cell<usize>>,
}

fn human() -> PlanOrigin {
    PlanOrigin::new(PlanOriginKind::Human)
}

fn artifact(kind: &str, data: Value) -> Artifact {
    json::from_value(json!({
        "id": "art_signals",
        "kind": kind,
        "name": "spec",
        "mediaType": "text/markdown",
        "contentHash": "art_signals",
        "size": 1,
        "version": 1,
        "producedBy": { "runId": "run_a" },
        "parents": [],
        "data": data,
        "createdAt": "t",
    }))
    .expect("an artifact")
}

fn spec(data: Value) -> Artifact {
    artifact("spec", data)
}

fn matrix(data: Value) -> Artifact {
    artifact("decision-matrix", data)
}

async fn make() -> Fixture {
    let clock = FakeClock::new();
    let mut stores = memory_stores(Some(Rc::new(clock.clone())));
    let puts = Rc::new(Cell::new(0));
    let plan = &mut stores.plan;
    plan.risks = Rc::new(Counted {
        inner: plan.risks.clone(),
        puts: puts.clone(),
    });
    plan.decisions = Rc::new(Counted {
        inner: plan.decisions.clone(),
        puts: puts.clone(),
    });
    plan.dependencies = Rc::new(Counted {
        inner: plan.dependencies.clone(),
        puts: puts.clone(),
    });
    let mut options = PlanServiceOptions::new(Rc::new(stores));
    options.clock = Some(Rc::new(clock.clone()));
    let service = PlanService::new(options);
    let input = EnsurePlanInput {
        request_id: Some("req_1".to_owned()),
        ..EnsurePlanInput::default()
    };
    let plan = service.ensure_plan(input, &system_origin()).await.unwrap().id;
    let input = RegisterInput {
        request_id: "req_1".to_owned(),
        items: vec![
            json!({ "slug": "a", "title": "A" }),
            json!({ "slug": "b", "title": "B" }),
        ],
        ..RegisterInput::default()
    };
    let items = service.register_work_items(&plan, input, &human()).await.unwrap().items;
    let source = SignalSource {
        plan_id: plan.clone(),
        work_item_id: Some(items[0].id.clone()),
        run_id: Some("run_a".to_owned()),
    };
    let fixture = Fixture {
        clock,
        service,
        plan,
        items,
        source,
        puts,
    };
    fixture.forget();
    fixture
}

impl Fixture {
    fn probes(&self) -> &Probes {
        &self.service.0.probes
    }

    /// `reconcile.mockClear(); snapshot.mockClear()`
    fn forget(&self) {
        self.probes().reconciliations.set(0);
        self.probes().snapshots.set(0);
        self.puts.set(0);
    }

    fn reconciled(&self) -> usize {
        self.probes().reconciliations.get()
    }

    fn snapshots(&self) -> usize {
        self.probes().snapshots.get()
    }

    async fn ingest(&self, artifact: &Artifact) -> IngestedSignals {
        self.service
            .ingest_artifact(artifact, self.source.clone())
            .await
            .unwrap()
    }

    /// A run with only a request, so no `record_produced` recovery pass.
    async fn record(&self, artifact: &Artifact) -> Vec<String> {
        let workspace = json::from_value(json!({ "hostId": "local", "cwd": "/w" })).expect("a workspace");
        let mut run = Run::new(
            "run_a".to_owned(),
            "wf".to_owned(),
            "1".to_owned(),
            RunStatus::Running,
            workspace,
            "t".to_owned(),
        );
        run.request_id = Some("req_1".to_owned());
        self.service.on_artifact_recorded(&run, artifact).await
    }

    async fn decide(&self, decision: Value) -> Decision {
        self.service
            .upsert_decision(&self.plan, &decision, &human())
            .await
            .unwrap()
    }

    async fn dependencies(&self) -> Vec<(String, String)> {
        let mut dependencies = self.service.stores().plan.dependencies.list().await.unwrap();
        dependencies.retain(|dependency| dependency.plan_id == self.plan);
        let shown = dependencies.into_iter();
        shown.map(|d| (d.from, d.status.to_string())).collect()
    }

    async fn journal(&self) -> Vec<PlanEvent> {
        self.service.journal_of(&self.plan).await.unwrap()
    }

    async fn entries(&self, kind: &str) -> Vec<Value> {
        let entries = self.journal().await;
        let entries = entries.iter().map(to_value).filter(|entry| entry["type"] == kind);
        entries.map(|entry| entry["payload"].clone()).collect()
    }
}

#[track_caller]
fn assert_matches(issues: &[String], patterns: &[&str]) {
    let all = issues.iter().zip(patterns);
    let fits = |(issue, pattern): (&String, &&str)| RegExp::new(pattern, "").expect("a pattern").test(issue);
    assert!(
        issues.len() == patterns.len() && all.clone().all(fits),
        "{issues:?} is not like {patterns:?}"
    );
}

fn with(mut base: Value, changes: &Value) -> Value {
    let changes = changes.as_object().expect("an object").clone();
    base.as_object_mut().expect("an object").extend(changes);
    base
}

#[test]
fn recovers_request_only_decision_replay_after_the_resolution_journal_append_fails() {
    local(async {
        let f = make().await;
        let decision = json!({
            "key": "store", "title": "Store", "options": [{ "key": "a", "name": "A" }], "blocks": ["a"],
        });
        let decision = f.decide(decision).await;
        let matrix = matrix(json!({ "key": "store", "title": "Store", "chosen": "a" }));
        f.forget();
        f.probes().failing_appends.set(1);
        assert_matches(
            &f.record(&matrix).await,
            &["decision 'store'.*transient journal failure"],
        );
        // The decision was written before its journal entry failed.
        let stored = f
            .service
            .stores()
            .plan
            .decisions
            .get(&decision.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.chosen.as_deref(), Some("a"));
        assert_eq!(stored.status.to_string(), "decided");
        assert_eq!(f.reconciled(), 0);
        let a = f.items[0].id.clone();
        assert_eq!(f.dependencies().await, [(a.clone(), "open".to_owned())]);

        assert_eq!(f.record(&matrix).await, [""; 0]);
        assert_eq!(f.reconciled(), 1);
        assert_eq!(f.dependencies().await, [(a, "satisfied".to_owned())]);
        // Recovery repairs dependencies; it does not recreate the failed decision event.
        assert_eq!(f.entries("decision.resolved").await.len(), 0);
        assert_eq!(f.entries("dependency.resolved").await.len(), 1);
        let rejected = f.entries("signals.rejected").await;
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0]["artifactId"], "art_signals");
        assert_eq!(rejected[0]["runId"], "run_a");

        let journal = f.journal().await;
        f.forget();
        assert_eq!(f.record(&matrix).await, [""; 0]);
        assert_eq!((f.reconciled(), f.snapshots()), (0, 0));
        assert_eq!(f.journal().await, journal);
    });
}

async fn recovers_after_failed_reads(failures: usize) {
    let f = make().await;
    let decision = json!({
        "key": "store", "title": "Store", "options": [{ "key": "a", "name": "A" }], "blocks": ["a"],
    });
    let decision = f.decide(decision).await;
    let input = EnsurePlanInput {
        key: Some("other".to_owned()),
        ..EnsurePlanInput::default()
    };
    let other = f.service.ensure_plan(input, &system_origin()).await.unwrap();
    let known = json!({ "key": "known", "title": "Known" });
    f.service.upsert_risk(&other.id, &known, &human()).await.unwrap();
    let matrix = matrix(json!({ "key": "store", "title": "Store", "chosen": "a" }));
    f.forget();
    f.probes().failing_snapshots.set(failures);

    assert_matches(
        &f.record(&matrix).await,
        &["decision 'store'.*transient snapshot failure"],
    );
    let stored = f
        .service
        .stores()
        .plan
        .decisions
        .get(&decision.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (stored.chosen.as_deref(), stored.status.to_string()),
        (Some("a"), "decided".to_owned())
    );
    assert_eq!(f.reconciled(), 1);
    let a = f.items[0].id.clone();
    assert_eq!(f.dependencies().await, [(a.clone(), "open".to_owned())]);

    // Pending recovery belongs to this plan, and survives another failed replay.
    let source = SignalSource {
        plan_id: other.id.clone(),
        ..SignalSource::default()
    };
    let elsewhere = spec(json!({ "risks": ["known"] }));
    f.service.ingest_artifact(&elsewhere, source).await.unwrap();
    assert_eq!(f.reconciled(), 1);
    for _ in 1..failures {
        assert_matches(
            &f.record(&matrix).await,
            &["plan intake failed: transient snapshot failure"],
        );
    }
    assert_eq!(f.record(&matrix).await, [""; 0]);
    assert_eq!(f.reconciled(), failures + 1);
    assert_eq!(f.dependencies().await, [(a, "satisfied".to_owned())]);
    assert_eq!(f.entries("decision.resolved").await.len(), 1);
    assert_eq!(f.entries("dependency.resolved").await.len(), 1);
    let rejected = f.entries("signals.rejected").await;
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0]["runId"], "run_a");

    let journal = f.journal().await;
    f.forget();
    assert_eq!(f.record(&matrix).await, [""; 0]);
    assert_eq!((f.reconciled(), f.snapshots()), (0, 0));
    assert_eq!(f.journal().await, journal);
}

#[test]
fn recovers_request_only_decision_replay_after_failed_reconciliation_reads() {
    local(async {
        recovers_after_failed_reads(1).await;
        recovers_after_failed_reads(2).await;
    });
}

#[test]
fn returns_known_risks_open_decisions_and_duplicate_dependencies_without_writing_or_reconciling() {
    local(async {
        let f = make().await;
        let mut spec = spec(json!({
            "risks": [{ "key": "flaky-tests", "title": "Flaky tests", "triggers": ["CI"], "mitigatedBy": ["b"] }],
            "decisions": [{
                "key": "store",
                "title": "Store",
                "criteria": [{ "key": "cost", "name": "Cost" }],
                "options": [{ "key": "a", "name": "A", "scores": { "cost": 3 } }],
                "consequences": ["migration"],
                "blocks": ["a"],
            }],
            "dependencies": ["b"],
        }));
        let first = f.ingest(&spec).await;
        let before = f.service.snapshot(&f.plan).await.unwrap();
        let journal = f.journal().await;
        f.clock.advance(1_000);
        f.forget();
        for id in ["art_signals", "art_later"] {
            spec.id = id.to_owned();
            let expected = IngestedSignals {
                dependencies: Vec::new(),
                ..first.clone()
            };
            assert_eq!(f.ingest(&spec).await, expected);
        }
        // No plan-wide reads hidden behind an idempotent journal.
        assert_eq!((f.reconciled(), f.snapshots(), f.puts.get()), (0, 0, 0));
        assert_eq!(f.service.snapshot(&f.plan).await.unwrap(), before);
        assert_eq!(f.journal().await, journal);
    });
}

#[test]
fn skips_key_only_risks_and_already_decided_matrices_without_changing_a_human_resolution() {
    local(async {
        let f = make().await;
        let risk = json!({ "key": "flaky-tests", "title": "Flaky tests" });
        let risk = f.service.upsert_risk(&f.plan, &risk, &human()).await.unwrap();
        let decision = json!({
            "key": "store",
            "title": "Store",
            "options": [{ "key": "a", "name": "A" }, { "key": "b", "name": "B" }],
            "chosen": "b",
        });
        let decision = f.decide(decision).await;
        let journal = f.journal().await;
        f.forget();
        let data = json!({
            "risks": ["flaky-tests"],
            "decisions": [{ "key": "store", "title": "Store", "chosen": "a", "rationale": "automated preference" }],
        });
        let source = SignalSource {
            plan_id: f.plan.clone(),
            ..SignalSource::default()
        };
        let result = f.service.ingest_artifact(&spec(data), source).await.unwrap();
        let expected = IngestedSignals {
            risks: vec![risk],
            decisions: vec![decision],
            ..IngestedSignals::default()
        };
        assert_eq!(result, expected);
        assert_eq!((f.reconciled(), f.snapshots()), (0, 0));
        assert_eq!(f.journal().await, journal);
    });
}

#[test]
fn does_not_treat_score_object_property_order_as_a_matrix_change() {
    local(async {
        let f = make().await;
        let scored = |scores: Value| json!({ "key": "store", "title": "Store", "options": [{ "key": "a", "name": "A", "scores": scores }] });
        let decision = f.decide(scored(json!({ "cost": 3, "speed": 4 }))).await;
        let journal = f.journal().await;
        f.forget();
        let turned = spec(json!({ "decisions": [scored(json!({ "speed": 4, "cost": 3 }))] }));
        assert_eq!(f.ingest(&turned).await.decisions, [decision]);
        assert_eq!(f.reconciled(), 0);
        assert_eq!(f.journal().await, journal);
    });
}

#[test]
fn reconciles_creations_and_decision_resolution_then_skips_the_same_resolved_matrix() {
    local(async {
        let f = make().await;
        let data = json!({
            "risks": ["flaky-tests"],
            "decisions": [{
                "key": "store", "title": "Store", "options": [{ "key": "a", "name": "A" }], "blocks": ["a"],
            }],
        });
        let initial = f.ingest(&spec(data)).await;
        assert_eq!(initial.risks[0].key, "flaky-tests");
        assert_eq!(initial.decisions[0].status.to_string(), "open");
        assert_eq!(initial.issues, [""; 0]);
        assert_eq!(f.reconciled(), 1);
        f.forget();
        let matrix = matrix(json!({ "key": "store", "title": "Store", "chosen": "a" }));
        let resolved = f.ingest(&matrix).await;
        assert_eq!(resolved.decisions[0].status.to_string(), "decided");
        assert_eq!(resolved.decisions[0].chosen.as_deref(), Some("a"));
        assert!(f.reconciled() > 0);
        let a = f.items[0].id.clone();
        assert_eq!(f.dependencies().await, [(a, "satisfied".to_owned())]);
        assert_eq!(f.entries("decision.resolved").await.len(), 1);
        assert_eq!(f.entries("dependency.resolved").await.len(), 1);
        let journal = f.journal().await;
        f.forget();
        assert_eq!(f.ingest(&matrix).await, resolved);
        assert_eq!(f.reconciled(), 0);
        assert_eq!(f.journal().await, journal);
    });
}

#[test]
fn reconciles_a_real_decision_change_without_relying_on_timestamps() {
    local(async {
        for changes in [
            json!({ "title": "New store" }),
            json!({ "question": "Which store?" }),
            json!({ "context": "New workload" }),
            json!({ "criteria": [{ "key": "cost", "name": "Cost", "weight": 2 }] }),
            json!({ "options": [{ "key": "a", "name": "A", "scores": { "cost": 4 } }] }),
            json!({ "scale": 5 }),
            json!({ "consequences": ["new migration"] }),
        ] {
            let f = make().await;
            let definition = json!({
                "key": "store",
                "title": "Store",
                "criteria": [{ "key": "cost", "name": "Cost" }],
                "options": [{ "key": "a", "name": "A", "scores": { "cost": 3 } }],
                "consequences": ["migration"],
            });
            let original = f.decide(definition.clone()).await;
            f.forget();
            let spec = spec(json!({ "decisions": [with(definition, &changes)] }));
            let out = f.ingest(&spec).await;
            let decision = to_value(&out.decisions[0]);
            let entries = f.entries("decision.updated").await;
            assert_eq!(entries.len(), 1, "{changes}");
            assert_eq!(entries[0]["decisionId"], original.id.as_str());
            // Defaults may stand beside what was given, in a criterion or an option.
            for (field, value) in changes.as_object().unwrap() {
                assert!(holds(&decision[field], value), "{field} in {decision}");
                assert!(holds(&entries[0]["changes"][field], value), "{field} in {}", entries[0]);
            }
            assert_eq!(out.decisions[0].updated_at, original.updated_at);
            assert_eq!(f.reconciled(), 1, "{changes}");
            let journal = f.journal().await;
            f.forget();
            assert_eq!(f.ingest(&spec).await, out);
            assert_eq!(f.reconciled(), 0, "{changes}");
            assert_eq!(f.journal().await, journal);
        }
    });
}

/// `toMatchObject`
fn holds(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected
            .iter()
            .all(|(key, expected)| actual.get(key).is_some_and(|actual| holds(actual, expected))),
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len() && actual.iter().zip(expected).all(|(a, e)| holds(a, e))
        }
        _ => actual == expected,
    }
}

#[test]
fn reconciles_risk_fields_and_new_affects_mitigation_and_trigger_members() {
    local(async {
        let f = make().await;
        let risk = json!({ "key": "flaky-tests", "title": "Flaky tests" });
        let original = f.service.upsert_risk(&f.plan, &risk, &human()).await.unwrap();
        f.forget();
        let changes = json!({
            "title": "CI flakes",
            "likelihood": 4,
            "impact": 5,
            "status": "accepted",
            "triggers": ["CI"],
        });
        let more = json!({
            "key": "flaky-tests",
            "mitigation": "Retry",
            "contingency": "Pause",
            "owner": "QA",
            "description": "Unstable CI",
            "affects": ["a", "b"],
            "mitigatedBy": ["b"],
        });
        let spec = spec(json!({ "risks": [with(more, &changes)] }));
        let out = f.ingest(&spec).await;
        let risk = to_value(&out.risks[0]);
        assert!(holds(&risk, &changes), "{risk}");
        assert_eq!(out.risks[0].closed_at.as_ref(), Some(&original.updated_at));
        assert_eq!(out.risks[0].updated_at, original.updated_at);
        let ids: Vec<String> = f.items.iter().map(|item| item.id.clone()).collect();
        assert_eq!(out.risks[0].affects, ids);
        assert_eq!(out.risks[0].mitigated_by, ids[1..]);
        assert_eq!(f.reconciled(), 1);
        assert_eq!(f.entries("risk.updated").await.len(), 1);
        let journal = f.journal().await;
        f.forget();
        assert_eq!(f.ingest(&spec).await, out);
        assert_eq!(f.reconciled(), 0);
        assert_eq!(f.journal().await, journal);
    });
}

#[test]
fn reconciles_a_new_blocker_on_a_decided_decision_even_when_its_record_is_unchanged() {
    local(async {
        let f = make().await;
        let decision = json!({
            "key": "store", "title": "Store", "options": [{ "key": "a", "name": "A" }], "chosen": "a",
        });
        let decision = f.decide(decision).await;
        f.forget();
        let spec = spec(json!({ "decisions": [{ "key": "store", "title": "Store", "blocks": ["b"] }] }));
        let out = f.ingest(&spec).await;
        let expected = IngestedSignals {
            decisions: vec![decision],
            ..IngestedSignals::default()
        };
        assert_eq!(out, expected);
        assert_eq!(f.reconciled(), 1);
        let b = f.items[1].id.clone();
        assert_eq!(f.dependencies().await, [(b, "satisfied".to_owned())]);
        f.forget();
        assert_eq!(f.ingest(&spec).await, out);
        assert_eq!(f.reconciled(), 0);
    });
}

#[test]
fn reconciles_a_new_explicit_dependency_but_skips_its_duplicate() {
    local(async {
        let f = make().await;
        let spec = spec(json!({ "dependencies": ["b"] }));
        assert_eq!(f.ingest(&spec).await.dependencies.len(), 1);
        assert_eq!(f.reconciled(), 1);
        f.forget();
        assert_eq!(f.ingest(&spec).await, IngestedSignals::default());
        assert_eq!(f.reconciled(), 0);
    });
}

#[test]
fn preserves_partial_decision_mutations_and_rejection_reports_without_reconciling_an_unchanged_rejection() {
    local(async {
        let f = make().await;
        let decision = json!({
            "key": "store", "title": "Store", "options": [{ "key": "a", "name": "A" }], "chosen": "unknown",
        });
        let bad = spec(json!({ "decisions": [decision] }));
        let out = f.ingest(&bad).await;
        assert_matches(&out.issues, &["decision 'store'.*unknown"]);
        let expected = IngestedSignals {
            issues: out.issues.clone(),
            ..IngestedSignals::default()
        };
        assert_eq!(out, expected);
        assert_eq!(f.reconciled(), 1); // Opening the record precedes the rejected choice.
        let decisions = f.service.snapshot(&f.plan).await.unwrap().decisions;
        assert_eq!(decisions[0].status.to_string(), "open");
        f.forget();
        assert_eq!(f.ingest(&bad).await, out);
        assert_eq!(f.reconciled(), 0);
        assert_eq!(f.entries("decision.opened").await.len(), 1);
        assert_eq!(f.entries("decision.resolved").await.len(), 0);
        let rejected = json!({ "artifactId": "art_signals", "runId": "run_a", "issues": out.issues });
        assert_eq!(f.entries("signals.rejected").await, [rejected.clone(), rejected]);
        f.forget();
        let data = json!({
            "risks": [{ "key": "off-grid", "title": "Off grid", "likelihood": 10 }],
            "dependencies": [42],
        });
        assert_eq!(f.ingest(&spec(data)).await.issues.len(), 2);
        assert_eq!(f.reconciled(), 0);
        // Rejections leave the plan lock usable for subsequent valid changes.
        assert_eq!(f.ingest(&spec(json!({ "risks": ["valid"] }))).await.issues, [""; 0]);
        assert_eq!(f.reconciled(), 1);
    });
}

#[test]
fn serialises_concurrent_identical_intake_and_still_adds_a_siblings_new_risk_association() {
    local(async {
        let f = make().await;
        let data = json!({ "risks": ["flaky-tests"], "decisions": [{ "key": "store", "title": "Store" }] });
        let spec = spec(data);
        let (first, second, third) = futures_util::join!(f.ingest(&spec), f.ingest(&spec), f.ingest(&spec));
        assert_eq!(second, first);
        assert_eq!(third, first);
        assert_eq!(f.reconciled(), 1);
        let source = SignalSource {
            work_item_id: Some(f.items[1].id.clone()),
            ..f.source.clone()
        };
        let sibling = f.service.ingest_artifact(&spec, source).await.unwrap();
        let ids: Vec<String> = f.items.iter().map(|item| item.id.clone()).collect();
        assert_eq!(sibling.risks[0].affects, ids);
        assert_eq!(f.reconciled(), 2);
        assert_eq!(f.entries("risk.raised").await.len(), 1);
        assert_eq!(f.entries("risk.updated").await.len(), 1);
        assert_eq!(f.entries("decision.opened").await.len(), 1);
    });
}
