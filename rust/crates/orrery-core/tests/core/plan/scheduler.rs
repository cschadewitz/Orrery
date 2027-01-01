use orrery_core::plan::{
    DependencyState, ExposureLevel, Schedule, ScheduleInput, SchedulingPolicyOverrides, compact_schedule,
    compute_schedule, decision_blocks, decision_blocks_in, explain_work_item,
};
use orrery_js::json;
use orrery_model::{Decision, Dependency, DependencyStatus, Plan, Risk, SchedulingStrategy, WorkItem};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::{T, changed, decision, dep, item, plan, risk};

/// What a schedule is computed from, with the records of a test in it.
#[derive(Clone)]
struct Planning {
    plan: Plan,
    items: Vec<WorkItem>,
    dependencies: Vec<Dependency>,
    risks: Vec<Risk>,
    decisions: Vec<Decision>,
    policy: Value,
    running: Vec<String>,
}

impl Planning {
    fn of(items: Vec<WorkItem>, dependencies: Vec<Dependency>) -> Self {
        Self {
            plan: plan(),
            items,
            dependencies,
            risks: Vec::new(),
            decisions: Vec::new(),
            policy: json!({}),
            running: Vec::new(),
        }
    }

    /// The plan most of these tests start from.
    fn shared() -> Self {
        let items = vec![
            item("core", json!({ "estimate": "M" })),
            item("api", json!({ "priority": "high" })),
            item("ui", json!({})),
            item("risky", json!({})),
            item("ext", json!({})),
            item("done-item", json!({ "status": "done" })),
        ];
        let store = json!({ "id": "dep_api_store", "target": { "kind": "decision", "decisionId": "dec_store" } });
        let vendor = json!({ "id": "dep_ext", "target": { "kind": "external", "key": "vendor" } });
        let dependencies = vec![
            dep("api", "core", json!({ "stage": "spec" })), // stage-level
            dep("api", "core", store),
            dep("ui", "api", json!({ "requiredBy": "build" })), // later phase
            dep("ext", "core", vendor),
        ];
        Self::of(items, dependencies)
    }

    fn with_risks(mut self, risks: Vec<Risk>) -> Self {
        self.risks = risks;
        self
    }

    fn with_store(mut self, extra: Value) -> Self {
        self.decisions = vec![decision("store", extra)];
        self
    }

    fn with_policy(mut self, policy: Value) -> Self {
        self.policy = policy;
        self
    }

    fn with_running(mut self, id: &str) -> Self {
        self.running = vec![id.to_owned()];
        self
    }

    /// The item called `slug` changed.
    fn with_item(mut self, slug: &str, extra: Value) -> Self {
        let item = self.items.iter_mut().find(|item| item.slug == slug).expect(slug);
        *item = changed(item, extra);
        self
    }

    /// The dependency called `id` changed.
    fn with_dependency(mut self, id: &str, extra: Value) -> Self {
        let dependency = self.dependencies.iter_mut().find(|d| d.id == id).expect(id);
        *dependency = changed(dependency, extra);
        self
    }

    fn schedule(&self) -> Schedule {
        let policy: SchedulingPolicyOverrides = json::from_value(self.policy.clone()).expect("a policy");
        compute_schedule(&ScheduleInput {
            plan: &self.plan,
            items: &self.items,
            dependencies: &self.dependencies,
            risks: &self.risks,
            decisions: &self.decisions,
            now: T,
            policy: Some(&policy),
            in_scope: None,
            running: &self.running,
        })
    }
}

fn risks() -> Vec<Risk> {
    vec![
        risk("boom", 5, 5, &["risky"], json!({})),
        risk("meh", 2, 2, &["core"], json!({ "mitigatedBy": ["wi_api"] })),
    ]
}

fn ready(schedule: &Schedule) -> Vec<&str> {
    schedule.ready.iter().map(|item| item.slug.as_str()).collect()
}

/// Each waiting item with what it waits for.
fn waiting(schedule: &Schedule) -> Vec<(&str, Vec<&str>)> {
    let waiting = schedule.waiting.iter();
    let details = waiting.map(|item| (&*item.slug, item.waiting_on.iter().map(|on| &*on.detail).collect()));
    details.collect()
}

fn unschedulable(schedule: &Schedule) -> Vec<(&str, &str)> {
    let items = schedule.unschedulable.iter();
    items.map(|item| (&*item.slug, &*item.reason)).collect()
}

fn reasons<'a>(schedule: &'a Schedule, id: &str) -> Vec<&'a str> {
    let reasons = &schedule.priorities[id].reasons;
    reasons.iter().map(String::as_str).collect()
}

fn critical(schedule: &Schedule) -> (Vec<&str>, f64) {
    let path = &schedule.critical_path;
    (path.work_item_ids.iter().map(String::as_str).collect(), path.length)
}

#[test]
fn separates_ready_waiting_held_and_settled_with_reasons() {
    let planning = Planning::shared().with_risks(risks()).with_store(json!({}));
    let s = planning.schedule();
    assert_eq!(ready(&s), ["core"]);
    assert_eq!(
        waiting(&s),
        [
            (
                "api",
                vec!["waiting for core to produce spec", "waiting for decision store"]
            ),
            ("ui", vec!["waiting for api to start (needed by build)"]),
            ("ext", vec!["waiting for external 'vendor'"]),
        ]
    );
    let [held] = &s.held[..] else {
        panic!("one item is held: {:?}", s.held)
    };
    assert_eq!((&*held.work_item_id, &*held.slug), ("wi_risky", "risky"));
    assert_eq!(held.level, ExposureLevel::Critical);
    assert!(held.reason.contains("boom"), "{}", held.reason);
    assert!(
        held.reason.contains("exceeds the plan's appetite (high)"),
        "{}",
        held.reason
    );
    assert_eq!(s.settled.done, ["wi_done-item"]);
    // core (M = 2) -> api (S, via core@spec, so only half of core is charged) -> ui (S, via api#build,
    // so the first half of ui overlaps api): 1 + (1 - 0.5) + 1.
    assert_eq!(critical(&s), (vec!["wi_core", "wi_api", "wi_ui"], 2.5));
    let core = reasons(&s, "wi_core");
    assert!(
        core.iter().any(|reason| reason.contains("unblocks 2 items (api, ui)")),
        "{core:?}"
    );
    assert!(core.contains(&"on the critical path (length 2.5)"), "{core:?}");
    assert!(core.contains(&"exposed to low risk: meh"), "{core:?}");
    // Every member of the reported path says so, not only its head.
    for id in &s.critical_path.work_item_ids {
        assert!(reasons(&s, id).contains(&"on the critical path (length 2.5)"), "{id}");
    }
    let risky = reasons(&s, "wi_risky");
    assert!(
        !risky.iter().any(|reason| reason.contains("critical path")),
        "{risky:?}"
    );
    // The "mitigates" reason is backed by a non-zero factor even for a low risk.
    let api = reasons(&s, "wi_api");
    assert!(api.contains(&"mitigates meh (low)"), "{api:?}");
    assert!(api.contains(&"priority high"), "{api:?}");
    assert_eq!(s.priorities["wi_api"].factors.mitigation, 0.25);
    assert_eq!(
        json::to_value(&s.open_decisions),
        json!([{ "decisionId": "dec_store", "key": "store", "title": "store", "blocks": ["wi_api"] }])
    );
    let explained = explain_work_item(&s, &planning.items, "wi_api");
    assert!(
        explained
            .iter()
            .any(|line| line.starts_with("api: pending (priority high)")),
        "{explained:?}"
    );
    for line in [
        "waiting: waiting for core to produce spec",
        "why: priority high",
        "why: on the critical path (length 2.5)",
        "critical path: core -> api -> ui",
        "wave 2 of 3",
    ] {
        assert!(explained.iter().any(|own| own == line), "{line} in {explained:?}");
    }
}

#[test]
fn keeps_settled_items_out_of_the_waves_and_the_critical_path() {
    // core is done; everything that waited for it is now the head of the remaining chain.
    let planning = Planning::shared().with_item("core", json!({ "status": "done" }));
    let s = planning.schedule();
    assert_eq!(s.settled.done, ["wi_core", "wi_done-item"]);
    assert_eq!(s.waves, [vec!["wi_api", "wi_risky", "wi_ext"], vec!["wi_ui"]]);
    assert_eq!(critical(&s), (vec!["wi_api", "wi_ui"], 1.5));
    assert!(reasons(&s, "wi_api").contains(&"on the critical path (length 1.5)"));
    let explained = explain_work_item(&s, &Planning::shared().items, "wi_core");
    assert!(
        !explained
            .iter()
            .any(|line| line.starts_with("wave ") || line.contains("critical path")),
        "{explained:?}"
    );
}

#[test]
fn charges_only_the_remaining_work_of_items_already_underway() {
    // core (M = 2) is in progress: half of it is left, and half of that gates api (core@spec).
    let started = Planning::shared().with_item("core", json!({ "status": "in-progress" }));
    assert_eq!(
        critical(&started.schedule()),
        (vec!["wi_core", "wi_api", "wi_ui"], 2.0) // 0.5 + 1.5
    );
    // Once core has produced its spec, api no longer waits for any of it.
    let produced = started.with_item("core", json!({ "produced": { "spec": "art_1" } }));
    assert_eq!(critical(&produced.schedule()), (vec!["wi_api", "wi_ui"], 1.5));
    // A dispatched item counts as underway even before its status flips.
    assert_eq!(
        critical(&Planning::shared().with_running("wi_ui").schedule()),
        // 1 (core@spec) + 1 (api) + 0.5 (what is left of ui: its pre-build half is spent, so none overlaps api)
        (vec!["wi_core", "wi_api", "wi_ui"], 2.5)
    );
}

#[test]
fn does_not_overlap_a_running_dependents_pre_phase_work_a_second_time() {
    // Both are M (2) and half done. d needs u by its build phase, halfway in: d's first half is
    // the half already spent, so the whole remaining unit of d waits for u's remaining unit.
    let underway = json!({ "estimate": "M", "status": "in-progress" });
    let s = Planning::of(
        vec![item("u", underway.clone()), item("d", underway)],
        vec![dep("d", "u", json!({ "requiredBy": "build" }))],
    )
    .schedule();
    assert_eq!(critical(&s), (vec!["wi_u", "wi_d"], 2.0));
}

#[test]
fn leaves_a_satisfied_stage_edge_out_of_the_critical_path_with_its_producers_remaining_predecessors() {
    // u is underway and has produced its spec, but still needs p by its build phase. d needs only
    // u's spec, so nothing ahead delays d: p's wait must not reach d through u.
    let s = Planning::of(
        vec![
            item("p", json!({ "estimate": "8" })),
            item(
                "u",
                json!({ "estimate": "M", "status": "in-progress", "produced": { "spec": "art_1" } }),
            ),
            item("d", json!({ "estimate": "8" })),
        ],
        vec![
            dep("u", "p", json!({ "requiredBy": "build" })),
            dep("d", "u", json!({ "stage": "spec" })),
        ],
    )
    .schedule();
    // p (8) then what is left of u (1), all of it past u's build gate: 8 + 1.
    assert_eq!(critical(&s), (vec!["wi_p", "wi_u"], 9.0));
    // Readiness keeps the full view: d is ready, the edge only stops counting toward the path.
    assert!(ready(&s).contains(&"d"));
    assert!(s.waves.iter().flatten().any(|id| id == "wi_d"));
}

#[test]
fn reports_what_an_open_decision_blocks_from_the_live_dependency_states() {
    let blocks = |planning: Planning| {
        let mut schedule = planning.schedule();
        assert_eq!(schedule.open_decisions.len(), 1);
        let open = schedule.open_decisions.remove(0);
        assert_eq!(open.key, "store");
        open.blocks
    };
    let deferred = Planning::shared().with_store(json!({ "status": "deferred" }));
    assert_eq!(blocks(deferred), ["wi_api"]);
    // A waived dependency, a settled dependent or a non-blocking edge is not "blocked" whatever the persisted status says.
    let shared = Planning::shared().with_store(json!({}));
    let waived = shared
        .clone()
        .with_dependency("dep_api_store", json!({ "status": "waived" }));
    assert!(blocks(waived).is_empty());
    let api_done = shared.clone().with_item("api", json!({ "status": "done" }));
    assert!(blocks(api_done).is_empty());
    let soft = shared.with_dependency("dep_api_store", json!({ "type": "soft" }));
    assert!(blocks(soft).is_empty());
}

#[test]
fn derives_what_a_decision_blocks_from_its_dependencies() {
    let on_store = |extra: Value| {
        let store = json!({
            "id": "dep_ui_store",
            "target": { "kind": "decision", "decisionId": "dec_store" },
            "status": "satisfied",
        });
        changed(&dep("ui", "core", store), extra)
    };
    let deps = [
        dep("api", "core", json!({})),
        on_store(json!({ "id": "dep_api_store", "from": "wi_api", "status": "open" })),
        on_store(json!({})),
        on_store(json!({ "id": "dep_docs_store", "from": "wi_docs", "status": "waived" })),
        on_store(json!({ "id": "dep_x_store", "from": "wi_x", "type": "soft", "status": "open" })),
        on_store(json!({ "id": "dep_api_store_build", "from": "wi_api", "status": "open", "requiredBy": "build" })),
    ];
    assert_eq!(decision_blocks("dec_store", &deps), ["wi_api", "wi_ui"]);
    assert_eq!(
        decision_blocks_in("dec_store", &deps, &[DependencyStatus::Open]),
        ["wi_api"]
    );
    assert!(decision_blocks("dec_other", &deps).is_empty());
}

#[test]
fn unblocks_on_produced_stages_decisions_accepted_risks_and_satisfied_externals() {
    let mut accepted = risks();
    accepted[0] = changed(&accepted[0], json!({ "status": "accepted" }));
    let later = Planning::shared()
        .with_item(
            "core",
            json!({ "status": "in-progress", "produced": { "spec": "art_1" } }),
        )
        .with_dependency("dep_ext", json!({ "status": "satisfied" }))
        .with_risks(accepted)
        .with_store(json!({ "status": "decided", "chosen": "sqlite" }));
    let s = later.schedule();
    assert_eq!(s.running, ["wi_core"]);
    assert_eq!(ready(&s), ["api", "ext", "risky"]); // api by priority + mitigation, then alphabetical among equals
    assert!(s.held.is_empty());
    let store = &s.dependency_states["dep_api_store"];
    assert_eq!(
        (store.state, &*store.detail),
        (DependencyState::Satisfied, "decision store = sqlite")
    );
    // ui may start once api is underway.
    assert!(ready(&later.with_running("wi_api").schedule()).contains(&"ui"));
}

#[test]
fn marks_items_behind_failures_as_unschedulable() {
    let failed = Planning::shared()
        .with_item("core", json!({ "status": "failed" }))
        .with_store(json!({}));
    let s = failed.schedule();
    assert_eq!(unschedulable(&s), [("api", "core is failed")]);
    assert_eq!(s.settled.failed, ["wi_core"]);
    // Once the dispatcher marks api blocked, ui's build-phase dependency fails too.
    let s = failed.with_item("api", json!({ "status": "blocked" })).schedule();
    assert_eq!(unschedulable(&s), [("api", "core is failed"), ("ui", "api is blocked")]);
}

#[test]
fn detects_cycles_among_unsettled_items() {
    let deps = vec![dep("x", "y", json!({})), dep("y", "x", json!({}))];
    let two = Planning::of(vec![item("x", json!({})), item("y", json!({}))], deps);
    let s = two.schedule();
    assert_eq!(s.cycles, [["wi_x", "wi_y"]]);
    let cycle = "dependency cycle: x -> y -> x";
    assert_eq!(unschedulable(&s), [("x", cycle), ("y", cycle)]);
    // Three items, listed in edge order from the smallest slug, whatever order they were registered in.
    let ring = Planning::of(
        vec![item("c", json!({})), item("b", json!({})), item("a", json!({}))],
        vec![
            dep("a", "c", json!({})),
            dep("c", "b", json!({})),
            dep("b", "a", json!({})),
        ],
    )
    .schedule();
    assert_eq!(unschedulable(&ring)[0].1, "dependency cycle: a -> c -> b -> a");
    // A done item cannot be part of a cycle any more.
    let stale = two.with_item("x", json!({ "status": "done" })).schedule();
    assert!(stale.cycles.is_empty());
    assert_eq!(ready(&stale), ["y"]);
}

#[test]
fn ignores_soft_edges_that_close_a_cycle_instead_of_stranding_both_items() {
    // x waits for y; y would *prefer* to come after x. The hint cannot be honoured - it is not a cycle.
    let s = Planning::of(
        vec![item("x", json!({})), item("y", json!({}))],
        vec![dep("x", "y", json!({})), dep("y", "x", json!({ "type": "soft" }))],
    )
    .schedule();
    assert!(s.cycles.is_empty());
    assert!(s.unschedulable.is_empty());
    assert_eq!(ready(&s), ["y"]);
    assert_eq!(
        waiting(&s),
        [("x", vec!["waiting for y to be done (currently pending)"])]
    );
    assert_eq!(s.waves, [["wi_y"], ["wi_x"]]);
    assert_eq!(
        json::to_value(&s.ignored_soft_dependencies),
        json!([{ "dependencyId": "dep_y_x", "from": "wi_y", "to": "wi_x" }])
    );
}

#[test]
fn keeps_soft_edges_that_only_order_and_a_soft_only_ring_never_blocks() {
    let two = || vec![item("x", json!({})), item("y", json!({}))];
    let x_after_y = dep("x", "y", json!({ "type": "soft" }));
    let soft = Planning::of(two(), vec![x_after_y.clone()]).schedule();
    assert!(soft.ignored_soft_dependencies.is_empty());
    assert_eq!(soft.waves, [["wi_y"], ["wi_x"]]); // still an ordering hint
    assert_eq!(ready(&soft), ["y", "x"]); // ... that never blocks dispatch, it only ranks y first
    let ring = Planning::of(two(), vec![x_after_y, dep("y", "x", json!({ "type": "soft" }))]).schedule();
    assert!(ring.cycles.is_empty());
    assert!(ring.unschedulable.is_empty());
    let ignored = ring.ignored_soft_dependencies.iter().map(|d| d.dependency_id.as_str());
    assert_eq!(ignored.collect::<Vec<_>>(), ["dep_y_x"]);
}

#[test]
fn still_reports_a_blocks_cycle_when_soft_edges_are_not_ordering() {
    let s = Planning::of(
        vec![item("x", json!({})), item("y", json!({}))],
        vec![dep("x", "y", json!({})), dep("y", "x", json!({}))],
    )
    .with_policy(json!({ "orderSoftDependencies": false }))
    .schedule();
    assert_eq!(s.cycles, [["wi_x", "wi_y"]]);
    assert_eq!(s.unschedulable.len(), 2);
}

#[test]
fn strategies_change_the_order() {
    let two = vec![item("safe", json!({})), item("hot", json!({}))];
    // high, within the default appetite
    let base = Planning::of(two.clone(), vec![]).with_risks(vec![risk("fire", 3, 4, &["hot"], json!({}))]);
    let fifo = base.clone().with_policy(json!({ "strategy": "fifo" })).schedule();
    assert_eq!(ready(&fifo), ["hot", "safe"]); // fifo ignores risk: equal age, alphabetical tie-break
    assert_eq!(fifo.priorities["wi_hot"].score, fifo.priorities["wi_safe"].score);
    let risk_first = base.with_policy(json!({ "strategy": "risk-first" })).schedule();
    assert_eq!(risk_first.ready[0].slug, "hot");
    let compact = json::to_value(&compact_schedule(&risk_first, &two));
    assert_eq!(compact["strategy"], "risk-first");
    let slugs: Vec<&Value> = compact["ready"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| &item["slug"])
        .collect();
    assert_eq!(slugs, ["hot", "safe"]);
    assert_eq!(compact["risk"]["open"], 1);
    assert_eq!(compact["risk"]["highestLevel"], "high");
}

#[test]
fn marks_a_self_dependent_item_unschedulable_while_a_soft_self_reference_is_just_ignored() {
    let looped = item("loop", json!({}));
    let s = Planning::of(
        vec![looped.clone(), item("after", json!({}))],
        vec![dep("loop", "loop", json!({})), dep("after", "loop", json!({}))],
    )
    .schedule();
    assert_eq!(s.cycles, [["wi_loop"]]);
    assert_eq!(unschedulable(&s), [("loop", "dependency cycle: loop -> loop")]);
    // The item behind it waits like it would for any pending upstream (the dispatcher marks it blocked later).
    assert_eq!(
        waiting(&s),
        [("after", vec!["waiting for loop to be done (currently pending)"])]
    );
    assert!(s.waves.is_empty());
    let explained = explain_work_item(&s, std::slice::from_ref(&looped), "wi_loop");
    let line = "cannot run: dependency cycle: loop -> loop";
    assert!(explained.iter().any(|own| own == line), "{explained:?}");
    let soft = Planning::of(vec![looped], vec![dep("loop", "loop", json!({ "type": "soft" }))]).schedule();
    assert!(soft.cycles.is_empty());
    assert_eq!(ready(&soft), ["loop"]);
    assert_eq!(
        json::to_value(&soft.ignored_soft_dependencies),
        json!([{ "dependencyId": "dep_loop_loop", "from": "wi_loop", "to": "wi_loop" }])
    );
    assert_eq!(soft.waves, [["wi_loop"]]);
}

#[test]
fn fails_the_dependants_of_a_superseded_decision_and_keeps_those_of_a_deferred_one_waiting() {
    let state = |schedule: &Schedule| json::to_value(&schedule.dependency_states["dep_api_store"]);
    let superseded = Planning::shared()
        .with_store(json!({ "status": "superseded" }))
        .schedule();
    assert_eq!(
        state(&superseded),
        json!({ "state": "failed", "detail": "decision store was superseded" })
    );
    assert_eq!(
        json::to_value(&superseded.unschedulable),
        json!([{
            "workItemId": "wi_api",
            "slug": "api",
            "reason": "decision store was superseded",
            "dependencyIds": ["dep_api_store"],
        }])
    );
    assert!(superseded.open_decisions.is_empty());
    let deferred = Planning::shared()
        .with_store(json!({ "status": "deferred" }))
        .schedule();
    assert!(deferred.unschedulable.is_empty());
    let api = waiting(&deferred).into_iter().find(|(slug, _)| *slug == "api");
    assert_eq!(
        api.expect("api waits").1,
        [
            "waiting for core to produce spec",
            "waiting for decision store (deferred)"
        ]
    );
    assert_eq!(
        json::to_value(&deferred.open_decisions),
        json!([{ "decisionId": "dec_store", "key": "store", "title": "store", "blocks": ["wi_api"] }])
    );
    // A decision missing from the snapshot altogether is a failure too, not an endless wait.
    assert_eq!(
        state(&Planning::shared().schedule()),
        json!({ "state": "failed", "detail": "decision dec_store is not in the plan" })
    );
}

#[test]
fn keeps_a_stage_level_dependency_satisfied_when_its_upstream_fails_after_producing_the_stage() {
    let core_failed_after_spec = Planning::shared()
        .with_item("core", json!({ "status": "failed", "produced": { "spec": "art_1" } }))
        .with_store(json!({ "status": "decided", "chosen": "sqlite" }));
    let s = core_failed_after_spec.schedule();
    assert_eq!(
        json::to_value(&s.dependency_states["dep_api_core@spec"]),
        json!({ "state": "satisfied", "detail": "core produced spec" })
    );
    assert_eq!(s.settled.failed, ["wi_core"]);
    assert!(s.unschedulable.is_empty());
    assert!(ready(&s).contains(&"api"));
    // The same failure fails a plain edge on core, which waits for the whole item ...
    let whole = json!({ "target": { "kind": "work-item", "workItemId": "wi_core" } });
    let whole = core_failed_after_spec
        .clone()
        .with_dependency("dep_api_core@spec", whole);
    assert_eq!(unschedulable(&whole.schedule()), [("api", "core is failed")]);
    // ... and a stage the upstream never got to produce.
    let no_spec = core_failed_after_spec.with_item("core", json!({ "produced": {} }));
    assert_eq!(unschedulable(&no_spec.schedule()), [("api", "core is failed")]);
}

/// `holdAboveAppetite` off only reports, `mitigateFirst` off drops the factor, and weights override the preset.
#[test]
fn policy_flags() {
    let base = Planning::shared().with_risks(risks()).with_store(json!({}));
    let reported = base
        .clone()
        .with_policy(json!({ "holdAboveAppetite": false }))
        .schedule();
    assert!(reported.held.is_empty());
    let mut slugs = ready(&reported);
    slugs.sort_unstable();
    assert_eq!(slugs, ["core", "risky"]);
    assert_eq!(reported.exposure["wi_risky"].level, ExposureLevel::Critical); // still visible, just not a hold
    assert!(reasons(&reported, "wi_risky").contains(&"exposed to critical risk: boom"));
    let policy = json::to_value(&reported.policy);
    assert_eq!(
        (&policy["holdAboveAppetite"], &policy["riskAppetite"]),
        (&json!(false), &json!("high"))
    );

    let no_mitigation = base.with_policy(json!({ "mitigateFirst": false })).schedule();
    assert_eq!(no_mitigation.priorities["wi_api"].factors.mitigation, 0.0);
    let api = reasons(&no_mitigation, "wi_api");
    assert!(!api.iter().any(|reason| reason.starts_with("mitigates")), "{api:?}");
    assert!(api.contains(&"priority high"), "{api:?}");

    // Weights: one item carries a high risk, the other a high priority; zeroing `risk` flips the order.
    let two = vec![item("safe", json!({ "priority": "high" })), item("hot", json!({}))];
    let two = Planning::of(two, vec![]).with_risks(vec![risk("fire", 3, 4, &["hot"], json!({}))]);
    let risk_first = two.clone().with_policy(json!({ "strategy": "risk-first" })).schedule();
    assert_eq!(ready(&risk_first), ["hot", "safe"]);
    let no_risk = json!({ "strategy": "risk-first", "weights": { "risk": 0 } });
    let no_risk = two.clone().with_policy(no_risk).schedule();
    assert_eq!(ready(&no_risk), ["safe", "hot"]);
    assert_eq!(no_risk.priorities["wi_hot"].factors.risk, 1.0); // the factor is still reported; only its weight is gone
    // The plan's own policy is the base the per-call overrides sit on.
    let mut strict = two;
    let own = json!({ "strategy": "risk-first", "weights": { "risk": 0 } });
    strict.plan.policy = changed(&strict.plan.policy, own);
    assert_eq!(ready(&strict.schedule()), ["safe", "hot"]);
    let fifo = strict.with_policy(json!({ "strategy": "fifo" })).schedule();
    assert_eq!(fifo.strategy, SchedulingStrategy::Fifo);
    assert_eq!(json::to_value(&fifo.policy)["weights"]["risk"], 0);
}
