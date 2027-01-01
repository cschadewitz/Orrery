//! A plan the plan methods can be tested against, built the way a real one is: through
//! `PlanService::register_work_items` from a decomposition, then moved along with the same calls
//! the engine and the CLI make. Nothing is written into the stores by hand, so what the read
//! methods project is exactly what a store would hold. From packages/daemon/test/plan-fixture.ts.
//!
//! It is deliberately a plan with something in every bucket: an item that may run now, one
//! waiting on another item, one waiting on a stage, one waiting on a decision, one waiting on
//! something outside Orrery, one held above the risk appetite, one done, one failed, and one
//! running under a claim held by a run that finished.
//!
//! Everything is on a `FakeClock`, so `asOf` and every `createdAt` are exact values in the
//! assertions rather than ranges.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Clock, FakeClock};
use orrery_js::json::{Value, from_value, json};
use orrery_model::{PlanOrigin, PlanOriginKind, WorkItemStatus};
use orrery_store::{Stores, WorkItemClaim, memory_stores};

use crate::service::{EnsurePlanInput, PlanDefaults, PlanService, PlanServiceOptions, RegisterInput, WorkItemChanges};

/// 2026-03-01T09:00:00.000Z
pub const PLAN_START: i64 = 1_772_355_600_000;

pub struct PlanFixture {
    pub clock: FakeClock,
    pub stores: Rc<Stores>,
    pub plan: PlanService,
    /// The plan every method in the tests is called with.
    pub plan_id: String,
    /// `slug -> workItemId`, so an assertion can name an item the way a person does.
    pub ids: IndexMap<String, String>,
    /// The decision's id and the risk's id, for the same reason.
    pub decision_id: String,
    pub risk_id: String,
}

/// Every write the fixture itself makes is the planner's, so that the `human` entries in the
/// journal after a test's own write are unambiguously the daemon's.
fn decomposition() -> PlanOrigin {
    PlanOrigin {
        actor: Some("planner".to_owned()),
        ..PlanOrigin::new(PlanOriginKind::Decomposition)
    }
}

impl PlanFixture {
    pub async fn new() -> Self {
        Self::over(|stores| stores).await
    }

    /// The same plan, in stores that a test changed first.
    pub async fn over(change: impl FnOnce(Stores) -> Stores) -> Self {
        let clock = FakeClock::at(PLAN_START);
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let stores = Rc::new(change(memory_stores(Some(shared.clone()))));
        let plan = PlanService::new(PlanServiceOptions {
            clock: Some(shared),
            defaults: PlanDefaults {
                plan_key: "sso".to_owned(),
                plan_name: "SSO rollout".to_owned(),
                ..PlanDefaults::default()
            },
            ..PlanServiceOptions::new(stores.clone())
        });

        let input = EnsurePlanInput {
            key: Some("sso".to_owned()),
            request_id: Some("req-1".to_owned()),
            ..EnsurePlanInput::default()
        };
        let made = plan.ensure_plan(input, &decomposition()).await.unwrap();
        let registered = plan
            .register_work_items(&made.id, register_input(), &decomposition())
            .await
            .unwrap();
        let ids: IndexMap<String, String> = (registered.items.into_iter())
            .map(|item| (item.slug, item.id))
            .collect();

        // Settle three items the way the engine does, through the service rather than the store.
        for (slug, status, run_id) in [
            ("auth-spike", WorkItemStatus::Done, None),
            ("auth-legacy", WorkItemStatus::Failed, None),
            ("auth-metrics", WorkItemStatus::InProgress, Some("run-metrics")),
        ] {
            let changes = WorkItemChanges {
                status: Some(status),
                run_id: run_id.map(str::to_owned),
                ..WorkItemChanges::default()
            };
            plan.update_work_item(&ids[slug], changes, &decomposition())
                .await
                .unwrap();
        }

        let fixture = PlanFixture {
            clock,
            stores,
            plan,
            plan_id: made.id,
            decision_id: registered.decisions[0].id.clone(),
            risk_id: (registered.risks.iter())
                .find(|risk| risk.key == "key-leak")
                .unwrap()
                .id
                .clone(),
            ids,
        };
        // A claim held by a run that no longer exists: releasing it is `claims.release`'s reason to
        // be (#88), and the owner being gone is what makes it releasable without `--force`.
        fixture.claim("auth-metrics", "run-metrics", Some("s-fan")).await;
        fixture
    }

    /// The same plan, plus a live run holding a claim - the case `claims.release` must refuse.
    pub async fn with_live_claim() -> Self {
        let fixture = Self::new().await;
        let created = json!({
            "workflowId": "sdlc-item",
            "workflowVersion": "1",
            "workItemId": fixture.ids["auth-api"],
            "workspace": { "hostId": "local", "cwd": "/work/orrery", "repo": "orrery", "branch": "main" },
            "vars": {},
        });
        fixture.append("run-live", "run.created", created).await;
        fixture.append("run-live", "run.started", json!({})).await;
        fixture.claim("auth-api", "run-live", None).await;
        fixture
    }

    /// Adds an event to a run's log.
    pub async fn append(&self, run_id: &str, kind: &str, payload: Value) {
        let event = json!({ "type": kind, "runId": run_id, "payload": payload });
        self.stores.events.append(from_value(event).unwrap()).await.unwrap();
    }

    /// The run takes the item, on a branch named after it.
    pub async fn claim(&self, slug: &str, run_id: &str, step_run_id: Option<&str>) {
        let claim = WorkItemClaim {
            work_item_id: self.ids[slug].clone(),
            run_id: run_id.to_owned(),
            branch: slug.to_owned(),
            step_run_id: step_run_id.map(str::to_owned),
            at: self.clock.iso_now(),
        };
        self.stores.claims.claim(claim).await.unwrap();
    }
}

fn register_input() -> RegisterInput {
    let list = |value: Value| value.as_array().unwrap().clone();
    RegisterInput {
        request_id: "req-1".to_owned(),
        items: list(json!([
            // Nothing blocks it: the root of the graph and the head of the critical path.
            { "slug": "auth-api", "title": "Add the SSO callback", "estimate": "L", "priority": "high" },
            // A plain `blocks` edge: waits for auth-api to be *done*.
            { "slug": "auth-ui", "title": "Wire the login button", "dependsOn": ["auth-api"], "estimate": "M" },
            // A stage-level edge: satisfied as soon as auth-api has produced a `spec`.
            { "slug": "auth-docs", "title": "Document the rollout", "dependsOn": ["auth-api@spec"] },
            // Waits for a decision nobody has made.
            {
                "slug": "auth-store",
                "title": "Choose and wire the session store",
                "dependsOn": ["decision:datastore"],
            },
            // Waits for something outside Orrery.
            { "slug": "auth-legal", "title": "Legal sign-off", "dependsOn": ["external:legal-review"] },
            // Carries a critical risk, which is above the plan's appetite: held.
            { "slug": "auth-crypto", "title": "Rotate the signing keys", "risks": ["key-leak"] },
            // Already settled, two ways.
            { "slug": "auth-spike", "title": "Spike the provider SDK", "kind": "spike" },
            { "slug": "auth-legacy", "title": "Retire the legacy login" },
            // In progress, and claimed by a run.
            { "slug": "auth-metrics", "title": "Instrument the login funnel" },
        ])),
        risks: list(json!([
            {
                "key": "key-leak",
                "title": "Signing key could leak during rotation",
                "category": "security",
                "likelihood": 4,
                "impact": 5,
                "affects": ["auth-crypto"],
                "mitigatedBy": ["auth-crypto"],
                "mitigation": "Rotate through the HSM and never write a key to disk.",
            },
            {
                "key": "vendor-slip",
                "title": "The provider's migration window may move",
                "category": "schedule",
                "likelihood": 2,
                "impact": 3,
                "affects": ["auth-api"],
            },
        ])),
        decisions: list(json!([
            {
                "key": "datastore",
                "title": "Where sessions live",
                "question": "Cookie, Redis or the database?",
                "criteria": [
                    { "key": "latency", "name": "Latency", "weight": 2 },
                    { "key": "ops", "name": "Operational cost", "weight": 1, "direction": "minimize" },
                ],
                "options": [
                    {
                        "key": "cookie",
                        "name": "Signed cookie",
                        "scores": { "latency": 9, "ops": 2 },
                        "pros": ["No new service"],
                    },
                    {
                        "key": "redis",
                        "name": "Redis",
                        "scores": { "latency": 8, "ops": 6 },
                        "cons": ["Another thing to run"],
                    },
                ],
                "blocks": ["auth-store"],
            },
        ])),
    }
}
