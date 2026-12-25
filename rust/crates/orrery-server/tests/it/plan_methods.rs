//! The plan's writes (#169) and `claims.release` (#88), over a plan built the way a real one is
//! (`orrery_plan::fixture`). From packages/daemon/test/plan-methods.test.ts, whose reads are tested in
//! orrery-reads.
//!
//! Every answer is asserted through its own protocol schema rather than by shape, because the schema is
//! the contract: a field the daemon forgot, or one it invented, fails here and not in a renderer.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::changes::SubscriptionSource;
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, Subscription as Attached, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::plan_control::{PlanControlModel, PlanControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, to_value};
use orrery_model::{OrreryEvent, WorkItemStatus};
use orrery_plan::fixture::PlanFixture;
use orrery_protocol::generated::plan::*;
use orrery_protocol::generated::plan_control::*;
use orrery_protocol::handshake::{CONTROL_METHODS, PLAN_READ_METHODS};
use orrery_protocol::subscriptions::PLAN_CHANGED;
use orrery_protocol::{
    CLAIMS_RELEASE_RESULT_SCHEMA, ClaimsListParams, ClaimsReleaseParams, ClaimsReleaseResult, DaemonCapability,
};
use orrery_reads::{PlanModel, ReadModel};
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{OrchestratorControl, SessionFactory, SessionOrigin};
use orrery_schema::Schema;
use orrery_server::change_feeds::change_feeds;
use orrery_server::subscriptions::{Subscription, SubscriptionOptions};
use orrery_server::{MethodSources, methods_for};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use serde::Serialize;

use crate::support::run;

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// An orchestrator over the plan's stores, which has no workflow and no agent.
pub fn orchestrator_over(f: &PlanFixture) -> Rc<dyn OrchestratorControl> {
    let clock: Rc<dyn Clock> = Rc::new(f.clock.clone());
    let mut options = OrchestratorOptions::new(
        (*f.stores).clone(),
        Rc::new(AgentRegistry::new(clock.clone())),
        Rc::new(WorkflowRegistry::default()),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.clock = Some(clock);
    Orchestrator::new(options)
}

/// The models over a plan, as the daemon makes them.
pub struct PlanModels {
    pub plans: Rc<PlanModel>,
    pub control: Rc<PlanControlModel>,
    pub reads: Rc<ReadModel>,
    pub run_control: Rc<ControlModel>,
}

impl PlanModels {
    pub fn over(f: &PlanFixture, orchestrator: &Rc<dyn OrchestratorControl>) -> Self {
        let clock: Option<Rc<dyn Clock>> = Some(Rc::new(f.clock.clone()));
        let plans = Rc::new(PlanModel::new(f.plan.clone(), orchestrator.clone(), clock.clone()));
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), clock.clone()));
        PlanModels {
            control: Rc::new(PlanControlModel::new(PlanControlModelOptions {
                plan: f.plan.clone(),
                orchestrator: orchestrator.clone(),
                plans: plans.clone(),
                actor: None,
                clock: clock.clone(),
            })),
            run_control: Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator: orchestrator.clone(),
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: None,
                clock,
            })),
            plans,
            reads,
        }
    }
}

struct Setup {
    f: PlanFixture,
    models: PlanModels,
}

impl Setup {
    async fn new() -> Self {
        Self::of(PlanFixture::new().await)
    }

    fn of(f: PlanFixture) -> Self {
        let models = PlanModels::over(&f, &orchestrator_over(&f));
        Setup { f, models }
    }

    fn plan_id(&self) -> String {
        self.f.plan_id.clone()
    }

    async fn dependencies(&self, slug: &str) -> DependenciesListResult {
        let params = DependenciesListParams {
            work_item_id: Some(slug.to_owned()),
            ..DependenciesListParams::new(self.plan_id())
        };
        let result = self.models.plans.dependencies_list(&params).await.unwrap();
        parsed(&DEPENDENCIES_LIST_RESULT_SCHEMA, &result);
        result
    }

    async fn item(&self, slug: &str) -> PlanItemView {
        let params = ItemsListParams::new(self.plan_id());
        let items = self.models.plans.items_list(&params).await.unwrap().items;
        items.into_iter().find(|item| item.slug == slug).unwrap()
    }

    async fn decide(&self, option: &str) -> Result<DecisionsDecideResult> {
        let params = DecisionsDecideParams::new(self.plan_id(), "datastore".to_owned(), option.to_owned());
        self.models.control.decide(&params).await
    }

    fn risk(&self, key: &str, status: &str) -> RisksUpdateParams {
        from_value(json!({ "planId": self.f.plan_id, "key": key, "status": status })).unwrap()
    }

    async fn release(&self, work_item_id: &str, force: bool) -> Result<ClaimsReleaseResult> {
        let params = ClaimsReleaseParams {
            work_item_id: work_item_id.to_owned(),
            force,
        };
        self.models.run_control.release_claim(params).await
    }

    /// `base(f, readOnly)`.
    fn sources(&self, read_only: bool) -> MethodSources {
        use DaemonCapability::{PlanRead, PlanWrite, RunsControl, RunsRead};
        let capabilities = if read_only {
            vec![RunsRead, PlanRead]
        } else {
            vec![RunsRead, RunsControl, PlanRead, PlanWrite]
        };
        MethodSources {
            reads: Some(self.models.reads.clone()),
            plans: Some(self.models.plans.clone()),
            // Both switches, because `--read-only` is one switch over both halves: the run controls
            // (which `claims.release` is one of since #169) and the plan writes go together.
            control: (!read_only).then(|| self.models.run_control.clone()),
            plan_control: (!read_only).then(|| self.models.control.clone()),
            ..MethodSources::new("0.5.0", capabilities)
        }
    }
}

/// The answer as JSON, once its schema has read it and kept every field.
fn parsed(schema: &Schema, answer: &impl Serialize) -> Json {
    let answer = to_value(answer);
    let read = schema.safe_parse(&answer).expect("the answer fits its schema");
    assert_eq!(read, answer);
    answer
}

#[track_caller]
fn refused_with<T: std::fmt::Debug>(answer: Result<T>, code: ErrorCode) {
    assert_eq!(answer.unwrap_err().code(), &code);
}

fn methods(sources: MethodSources) -> Vec<String> {
    methods_for(&Rc::new(sources)).into_keys().collect()
}

#[test]
fn dependencies_waive_waives_the_edge_and_journals_it_with_the_daemon_as_the_actor() {
    run(async {
        let s = Setup::new().await;
        let dependency_id = s.dependencies("auth-ui").await.dependencies[0].id.clone();
        let waive = DependenciesWaiveParams {
            rationale: Some("shipping without the UI".to_owned()),
            ..DependenciesWaiveParams::new(s.plan_id(), dependency_id.clone())
        };
        let result = s.models.control.waive_dependency(&waive).await.unwrap();
        let result = parsed(&DEPENDENCIES_WAIVE_RESULT_SCHEMA, &result);
        assert_eq!(result["dependency"]["status"], "waived");
        assert_eq!(result["dependency"]["evaluation"]["state"], "waived");
        assert_eq!(result["dependency"]["resolution"], "shipping without the UI");

        let journal = to_value(&s.f.plan.journal_of(&s.f.plan_id).await.unwrap());
        let mut entries = journal.as_array().unwrap().iter();
        let entry = entries.rfind(|entry| entry["type"] == "dependency.resolved").unwrap();
        assert_eq!(entry["origin"], json!({ "kind": "human", "actor": "daemon" }));
        assert_includes(
            &entry["payload"],
            json!({ "dependencyId": dependency_id, "status": "waived" }),
        );

        // And the item it blocked may now run.
        assert_eq!(s.item("auth-ui").await.classification, ItemClassification::Ready);

        // A dependency from another plan is refused rather than quietly honoured.
        let elsewhere = DependenciesWaiveParams::new("plan_other".to_owned(), dependency_id);
        refused_with(
            s.models.control.waive_dependency(&elsewhere).await,
            ErrorCode::PlanNotFound,
        );
    });
}

/// The plan on the params is what a client scoped its screen to: an id that is in no plan, or in another
/// one, is refused by the plan the caller named.
#[test]
fn dependencies_waive_refuses_an_id_that_the_plan_does_not_have() {
    run(async {
        let s = Setup::new().await;
        let unknown = DependenciesWaiveParams::new(s.plan_id(), "dep_nope".to_owned());
        let error = s.models.control.waive_dependency(&unknown).await.unwrap_err();
        assert_eq!(error.code(), &ErrorCode::PlanInvalid);
        assert_eq!(error.message(), "dependency 'dep_nope' is not in plan sso");
    });
}

#[test]
fn decisions_decide_unblocks_the_dependency_that_was_waiting_on_it() {
    run(async {
        let s = Setup::new().await;
        let params = DecisionsDecideParams {
            rationale: Some("ops said so".to_owned()),
            ..DecisionsDecideParams::new(s.plan_id(), "datastore".to_owned(), "redis".to_owned())
        };
        let result = s.models.control.decide(&params).await.unwrap();
        let result = parsed(&DECISIONS_DECIDE_RESULT_SCHEMA, &result);
        assert_eq!(result["choice"], "redis");
        assert_eq!(result["decision"]["status"], "decided");
        assert_eq!(result["decision"]["decidedBy"], "human");
        assert_eq!(result["decision"]["rationale"], "ops said so");
        // The matrix's own pick travels beside the person's, which is how a client shows that they
        // differ without the daemon deciding what that means.
        assert_eq!(result["recommended"], "cookie");

        let dependencies = to_value(&s.dependencies("auth-store").await.dependencies);
        assert_eq!(dependencies[0]["status"], "satisfied");
        let evaluation = json!({ "state": "satisfied", "detail": "decision datastore = redis" });
        assert_eq!(dependencies[0]["evaluation"], evaluation);
        assert_eq!(s.item("auth-store").await.classification, ItemClassification::Ready);

        // An option the decision does not offer is refused, not invented.
        let error = s.decide("carrier-pigeon").await.unwrap_err();
        assert_eq!(error.code(), &ErrorCode::PlanInvalid);
        assert_eq!(
            error.message(),
            "'carrier-pigeon' is not an option of decision 'datastore': cookie, redis"
        );
    });
}

#[test]
fn decisions_reopen_clears_the_choice_and_names_the_dependencies_it_reopened() {
    run(async {
        let s = Setup::new().await;
        s.decide("redis").await.unwrap();
        let dependency_id = s.dependencies("auth-store").await.dependencies[0].id.clone();

        let params = DecisionsReopenParams {
            plan_id: s.plan_id(),
            key: "datastore".to_owned(),
        };
        let result = s.models.control.reopen(&params).await.unwrap();
        let result = parsed(&DECISIONS_REOPEN_RESULT_SCHEMA, &result);
        assert_eq!(result["decision"]["status"], "open");
        assert_eq!(result["decision"].get("chosen"), None);
        assert_eq!(result["reopenedDependencyIds"], json!([dependency_id]));

        let after = to_value(&s.dependencies("auth-store").await.dependencies);
        assert_eq!(after[0]["status"], "open");
        assert_eq!(s.item("auth-store").await.classification, ItemClassification::Waiting);
    });
}

#[test]
fn risks_update_accepts_a_risk_which_releases_the_item_it_was_holding() {
    run(async {
        let s = Setup::new().await;
        let result = s.models.control.update_risk(&s.risk("key-leak", "accepted")).await;
        let result = parsed(&RISKS_UPDATE_RESULT_SCHEMA, &result.unwrap());
        assert_eq!(result["risk"]["status"], "accepted");
        assert_eq!(result["risk"]["open"], false);
        assert!(result["risk"]["closedAt"].is_string());

        let crypto = to_value(&s.item("auth-crypto").await);
        assert_eq!(crypto["classification"], "ready");
        assert_eq!(crypto["risk"]["level"], "none");

        let unknown = s.models.control.update_risk(&s.risk("nope", "closed")).await;
        refused_with(unknown, ErrorCode::PlanInvalid);
    });
}

// `claims.release` is a run control, not a plan write (#169): it is in `CONTROL_METHODS` on the wire and
// needs no `PlanService`. The plan fixture still exercises it, because a plan is what puts a claim on a
// work item in the first place.
#[test]
fn claims_release_makes_an_abandoned_item_eligible_for_scheduling_again() {
    run(async {
        let s = Setup::new().await;
        let item_id = &s.f.ids["auth-metrics"];
        let result = s.release(item_id, false).await.unwrap();
        let result = parsed(&CLAIMS_RELEASE_RESULT_SCHEMA, &result);
        assert_eq!(result["claim"]["workItemId"], json!(item_id));
        assert_eq!(result["claim"]["owner"]["runId"], "run-metrics");
        assert_eq!(result["claim"]["owner"]["missing"], true);
        // #123: releasing abandoned ownership also repairs the persisted scheduling state.
        assert_eq!(s.f.stores.claims.get(item_id).await.unwrap(), None);
        assert_eq!(result.get("note"), None);
        let item = s.f.stores.work_items.get(item_id).await.unwrap().unwrap();
        assert_eq!(item.status, WorkItemStatus::Pending);

        refused_with(s.release("wi_nope", false).await, ErrorCode::ClaimNotFound);
    });
}

#[test]
fn claims_release_refuses_while_the_owner_run_is_live_and_obeys_force() {
    run(async {
        let s = Setup::of(PlanFixture::with_live_claim().await);
        let item_id = &s.f.ids["auth-api"];
        refused_with(s.release(item_id, false).await, ErrorCode::RunState);
        // `claims.list` predicted that refusal, which is what lets a client grey the action out.
        let params: ClaimsListParams = from_value(json!({ "workItemId": item_id })).unwrap();
        let listed = to_value(&s.models.reads.claims_list(&params, None).await.unwrap());
        assert_eq!(listed["claims"][0]["owner"]["releasable"], false);

        let forced = s.release(item_id, true).await.unwrap();
        let forced = parsed(&CLAIMS_RELEASE_RESULT_SCHEMA, &forced);
        assert_eq!(forced["claim"]["owner"]["runId"], "run-live");
        // This item is not in-progress, so there is nothing left over to warn about.
        assert_eq!(forced.get("note"), None);
        assert_eq!(s.f.stores.claims.get(item_id).await.unwrap(), None);
    });
}

#[test]
fn advertises_the_nine_reads_and_the_writes_only_when_it_is_not_read_only() {
    run(async {
        let s = Setup::new().await;
        let writable = methods(s.sources(false));
        let has = |table: &[String], method: &str| table.iter().any(|name| name == method);
        for method in PLAN_READ_METHODS {
            assert!(has(&writable, method), "{method}");
        }
        for method in [
            "dependencies.waive",
            "decisions.decide",
            "decisions.reopen",
            "risks.update",
        ] {
            assert!(has(&writable, method), "{method}");
        }
        // A control method, and it is in the table on `control` rather than on `plan_control`.
        assert!(has(&writable, "claims.release"));
        let runs_only = MethodSources {
            plan_control: None,
            ..s.sources(false)
        };
        assert!(has(&methods(runs_only), "claims.release"));

        let read_only = methods(s.sources(true));
        for method in PLAN_READ_METHODS {
            assert!(has(&read_only, method), "{method}");
        }
        // The whole of `--read-only`: absent, not present and refusing.
        for method in CONTROL_METHODS {
            assert!(!has(&read_only, method), "{method}");
        }
    });
}

#[test]
fn omits_all_nine_reads_when_the_daemon_was_given_no_plan_service() {
    run(async {
        let s = Setup::new().await;
        let table = methods(MethodSources {
            reads: Some(s.models.reads.clone()),
            ..MethodSources::new("0.5.0", vec![DaemonCapability::RunsRead])
        });
        for method in PLAN_READ_METHODS {
            assert!(!table.iter().any(|name| name == method), "{method}");
        }
    });
}

/// An engine in which nothing happens.
struct Quiet;

#[async_trait(?Send)]
impl SubscriptionSource for Quiet {
    fn subscribe(&self, _: Rc<dyn Fn(&OrreryEvent)>, _: Option<&str>) -> Attached {
        Attached::new(|| {})
    }
    async fn events_range(&self, _: &str, _: Option<i64>, _: Option<i64>) -> Result<Vec<OrreryEvent>> {
        Ok(Vec::new())
    }
}

#[test]
fn plan_changed_reaches_a_store_wide_subscriber_after_a_write_and_never_a_run_scoped_one() {
    run(async {
        let s = Setup::new().await;
        let sources = MethodSources {
            plan_source: Some(s.f.stores.plan.journal.clone()),
            ..MethodSources::new("0.5.0", Vec::new())
        };
        let sent = Rc::new(RefCell::new(Vec::new()));
        let subscription = |id: &str, params: Json| {
            let sent = sent.clone();
            Subscription::new(SubscriptionOptions {
                id: id.to_owned(),
                params: from_value(params).unwrap(),
                source: Rc::new(Quiet),
                send: Rc::new(move |message| sent.borrow_mut().push(to_value(&message))),
                changes: change_feeds(&sources, &(Rc::new(|| None) as _)),
                peers: None,
                live_inputs: None,
                batch_ms: None,
            })
        };
        let wide = subscription("sub-1", json!({ "methods": [PLAN_CHANGED] }));
        let scoped = subscription("sub-2", json!({ "runId": "run-metrics" }));
        wide.start().await.unwrap();
        scoped.start().await.unwrap();

        let accepted = s.models.control.update_risk(&s.risk("key-leak", "accepted")).await;
        accepted.unwrap();
        wide.stop();
        scoped.stop();

        // One frame per journal entry, all on the store-wide subscription.
        let sent = sent.take();
        assert!(!sent.is_empty());
        for message in &sent {
            assert_eq!(message["method"], PLAN_CHANGED);
            assert_eq!(message["params"]["subscriptionId"], "sub-1");
        }
        let about_risks = |message: &&Json| {
            let kinds = message["params"]["kinds"].as_array().unwrap();
            kinds.iter().any(|kind| kind == "risks")
        };
        let risk = &sent.iter().find(about_risks).unwrap()["params"];
        assert_includes(
            risk,
            json!({ "planId": s.f.plan_id, "kinds": ["risks", "schedule", "journal"] }),
        );
        assert!(risk["seq"].is_number());
        // No `runId`: a plan outlives every run in it, so there is none to scope it to.
        assert_eq!(risk.get("runId"), None);
    });
}
