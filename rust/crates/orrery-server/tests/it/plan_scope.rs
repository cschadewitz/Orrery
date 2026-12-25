//! Plan access scoped per plan (#366). A credential whose resource scope names its plans may
//! read and decide on those plans, through the plan methods only. Any other plan answers as a
//! plan that does not exist, in lists and lookups alike; a run id the principal's run scope
//! hides never leaves an item, claim or journal view; `plan.changed` reaches only principals
//! that can see the plan; and nothing workspace-wide opens to a plan-scoped principal.
//!
//! The plan is `orrery_plan::fixture`'s, driven through the real method table and the guard, so
//! what is asserted is what a socket or HTTP caller would receive. From the first half of
//! packages/daemon/test/plan-scope-366.test.ts; issuing such a credential is orrery-auth's test.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, PresetName, PrincipalKind, RunScope};
use orrery_auth::{
    Authorizer, AuthorizerOptions, EngineSource, MethodContext, MethodTable, Permission, Principal, RequestMeta,
    ResourceScope, bind_principal,
};
use orrery_base::{Clock, Json, OrreryError, Result, Subscription, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{stringify, to_value};
use orrery_model::{OrreryEvent, OrreryEventInput, OrreryEventType, Plan, PlanOrigin, PlanOriginKind};
use orrery_plan::EnsurePlanInput;
use orrery_plan::fixture::PlanFixture;
use orrery_protocol::subscriptions::PLAN_CHANGED;
use orrery_protocol::{DaemonCapability, ProtocolError, wire_error};
use orrery_reads::{PlanModel, ReadModel};
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{OrchestratorControl, SessionFactory, SessionOrigin};
use orrery_server::{MethodSources, methods_for};
use orrery_store::{DocumentStore, EventFilter, EventListener, EventRange, EventStore};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::run;

const PLAN_GRANTS: [Permission; 2] = [Permission::PlanRead, Permission::PlanWrite];

/// What the plan service reads of the stores, and what they refuse.
#[derive(Default)]
struct Watch {
    /// The plans asked for by id. `PlanService::snapshot` starts with one, so a plan whose id is not
    /// here had no view built.
    plans: RefCell<Vec<String>>,
    unreadable: RefCell<Option<String>>,
    /// The runs whose whole log was read, as `PlanService::agent_slot_waits` does. The guard reads
    /// only a run's first event, and the other plan reads none.
    logs: RefCell<Vec<String>>,
}

struct WatchedPlans(Rc<dyn DocumentStore<Plan>>, Rc<Watch>);

#[async_trait(?Send)]
impl DocumentStore<Plan> for WatchedPlans {
    async fn get(&self, id: &str) -> Result<Option<Plan>> {
        self.1.plans.borrow_mut().push(id.to_owned());
        if self.1.unreadable.borrow().as_deref() == Some(id) {
            return Err(OrreryError::plain("hidden plan store unreadable"));
        }
        self.0.get(id).await
    }
    async fn put(&self, plan: Plan) -> Result<()> {
        self.0.put(plan).await
    }
    async fn put_many(&self, plans: Vec<Plan>) -> Result<()> {
        self.0.put_many(plans).await
    }
    async fn delete(&self, id: &str) -> Result<()> {
        self.0.delete(id).await
    }
    async fn list(&self) -> Result<Vec<Plan>> {
        self.0.list().await
    }
}

struct WatchedEvents(Rc<dyn EventStore>, Rc<Watch>);

#[async_trait(?Send)]
impl EventStore for WatchedEvents {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.0.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.1.logs.borrow_mut().push(run_id.to_owned());
        self.0.read(run_id).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.0.read_types(run_id, types).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.0.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.0.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.0.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.0.subscribe(listener, filter)
    }
}

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

fn principal(id: &str, permissions: impl IntoIterator<Item = Permission>, scope: ResourceScope) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(format!("cred-{id}")),
        permissions: permissions.into_iter().collect(),
        scope,
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn of_preset(id: &str, preset: PresetName) -> Principal {
    principal(id, preset.permissions(), preset.scope())
}

/// Every workflow, these runs, and only the plan `sso`.
fn sso_only(runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: Grant::All,
        runs,
        plans: Some(Grant::Only(vec!["sso".to_owned()])),
    }
}

fn meta() -> RequestMeta {
    RequestMeta::of(AuditTransport::Socket)
}

struct Setup {
    f: PlanFixture,
    watch: Rc<Watch>,
    /// A second plan the scoped principal must not be able to tell from a plan that is not there.
    other: Plan,
    authorizer: Rc<Authorizer>,
    audit: Rc<MemoryAuditSink>,
    table: MethodTable,
    /// The bounded client the issue is about: its own runs, and one plan to coordinate.
    bot: Principal,
    owner: Principal,
}

impl Setup {
    async fn new() -> Self {
        let watch = Rc::<Watch>::default();
        let watching = watch.clone();
        let f = PlanFixture::over(|mut stores| {
            stores.events = Rc::new(WatchedEvents(stores.events.clone(), watching.clone()));
            stores.plan.plans = Rc::new(WatchedPlans(stores.plan.plans.clone(), watching));
            stores
        })
        .await;
        let billing = EnsurePlanInput {
            key: Some("billing".to_owned()),
            request_id: Some("req-2".to_owned()),
            ..EnsurePlanInput::default()
        };
        let by = PlanOrigin {
            actor: Some("t".to_owned()),
            ..PlanOrigin::new(PlanOriginKind::Human)
        };
        let other = f.plan.ensure_plan(billing, &by).await.unwrap();

        // A run the bot started, holding a claim on an item of the visible plan.
        let created = json!({
            "workflowId": "sdlc-item",
            "workflowVersion": "1",
            "workspace": { "hostId": "local", "cwd": "/work/orrery", "repo": "orrery", "branch": "main" },
            "vars": {},
        });
        f.append("run-mine", "run.created", created).await;
        f.claim("auth-api", "run-mine", None).await;

        let clock: Rc<dyn Clock> = Rc::new(f.clock.clone());
        let mut options = OrchestratorOptions::new(
            (*f.stores).clone(),
            Rc::new(AgentRegistry::new(clock.clone())),
            Rc::new(WorkflowRegistry::default()),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        );
        options.clock = Some(clock.clone());
        let orchestrator: Rc<dyn OrchestratorControl> = Orchestrator::new(options);

        let ownership = OwnershipStore::in_memory();
        ownership.record("run-mine", "bot").unwrap();
        let audit = Rc::new(MemoryAuditSink::default());
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(EngineSource::new(orchestrator.clone()), ownership)
        });

        let reads = Rc::new(ReadModel::new(orchestrator.clone(), Some(clock.clone())));
        let capabilities = vec![
            DaemonCapability::RunsRead,
            DaemonCapability::RunsControl,
            DaemonCapability::PlanRead,
            DaemonCapability::PlanWrite,
        ];
        let sources = Rc::new(MethodSources {
            reads: Some(reads.clone()),
            plans: Some(Rc::new(PlanModel::new(
                f.plan.clone(),
                orchestrator.clone(),
                Some(clock.clone()),
            ))),
            control: Some(Rc::new(ControlModel::new(ControlModelOptions {
                engine: None,
                orchestrator,
                reads,
                generations: None,
                permissions_file: None,
                config: None,
                clock: Some(clock),
            }))),
            ..MethodSources::new("0.9.0", capabilities)
        });
        let table = authorizer.guard(&methods_for(&sources));

        let client = PresetName::Client.permissions();
        let bot = principal("bot", client.into_iter().chain(PLAN_GRANTS), sso_only(RunScope::Owned));
        let owner = of_preset("owner", PresetName::Owner);
        // Only what the calls under test read.
        watch.plans.take();
        watch.logs.take();
        Setup {
            f,
            watch,
            other,
            authorizer,
            audit,
            table,
            bot,
            owner,
        }
    }

    async fn call(&self, who: &Principal, method: &str, params: Json) -> Result<Json> {
        let method = &self.table[method];
        let params = method.params.parse(&params).unwrap();
        let ctx = bind_principal(&MethodContext::default(), who.clone(), meta());
        (method.handle)(params, ctx).await
    }

    async fn refused(&self, who: &Principal, method: &str, params: Json) -> ProtocolError {
        let answer = self.call(who, method, params).await;
        wire_error(&answer.expect_err("a refusal"))
    }

    /// `items.list` of the plan `sso`.
    async fn items(&self, who: &Principal) -> Json {
        let params = json!({ "planId": "sso", "limit": 200, "offset": 0 });
        self.call(who, "items.list", params).await.unwrap()
    }

    /// `journal.list` of the plan `sso`.
    async fn journal(&self, who: &Principal) -> Json {
        let params = json!({ "planId": "sso", "limit": 500 });
        self.call(who, "journal.list", params).await.unwrap()
    }

    /// `schedule.explain` of the item whose run is `run-metrics`.
    async fn explain(&self, who: &Principal) -> Json {
        let params = json!({ "planId": self.f.plan_id, "workItemId": self.f.ids["auth-metrics"] });
        self.call(who, "schedule.explain", params).await.unwrap()
    }

    /// The code the principal is refused an operation with, before any params are read.
    fn operation_refused(&self, who: &Principal, method: &str) -> String {
        let checked = self.authorizer.check_operation(who, method, true, &meta());
        wire_error(&checked.expect_err(method)).code
    }
}

fn item<'a>(items: &'a Json, slug: &str) -> &'a Json {
    let items = items["items"].as_array().unwrap();
    items.iter().find(|item| item["slug"] == slug).unwrap()
}

/// The keys of the plans in an answer of `plans.list`.
fn keys(answer: &Json) -> Vec<&str> {
    let plans = answer["plans"].as_array().unwrap();
    plans.iter().map(|plan| plan["key"].as_str().unwrap()).collect()
}

fn strings(list: &Json) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|text| text.as_str().unwrap())
        .collect()
}

#[test]
fn lists_only_that_plan_and_reads_it_by_id_or_by_key() {
    run(async {
        let s = Setup::new().await;
        let all = s.call(&s.owner, "plans.list", json!({})).await.unwrap();
        let mut all = keys(&all);
        all.sort_unstable();
        assert_eq!(all, ["billing", "sso"]);
        let mine = s.call(&s.bot, "plans.list", json!({})).await.unwrap();
        assert_eq!(keys(&mine), ["sso"]);

        let by_key = s.call(&s.bot, "plan.get", json!({ "planId": "sso" })).await.unwrap();
        assert_includes(&by_key, json!({ "plan": { "id": s.f.plan_id } }));
        let by_id = json!({ "planId": s.f.plan_id });
        let by_id = s.call(&s.bot, "plan.get", by_id).await.unwrap();
        assert_includes(&by_id, json!({ "plan": { "key": "sso" } }));
    });
}

#[test]
fn builds_no_view_of_a_hidden_plan_so_it_cannot_slow_or_fail_the_scoped_list() {
    run(async {
        let s = Setup::new().await;
        s.call(&s.bot, "plans.list", json!({})).await.unwrap();
        // One view of one plan: the plan by its id, and then once more in its snapshot.
        assert_eq!(*s.watch.plans.borrow(), [s.f.plan_id.as_str(); 2]);
        // A hidden plan whose read fails does not take the scoped list down with it.
        *s.watch.unreadable.borrow_mut() = Some(s.other.id.clone());
        let mine = s.call(&s.bot, "plans.list", json!({})).await.unwrap();
        assert_includes(&mine, json!({ "plans": [{ "key": "sso" }] }));
        let owner = s.refused(&s.owner, "plans.list", json!({})).await;
        assert_eq!(owner.message, "hidden plan store unreadable");
    });
}

#[test]
fn gets_for_another_plan_exactly_what_a_plan_that_does_not_exist_gets() {
    run(async {
        let s = Setup::new().await;
        // The refusal, without the id that was asked for.
        let refused = async |who: &Principal, method: &str, plan_id: &str| {
            let refusal = s.refused(who, method, json!({ "planId": plan_id })).await;
            let message = refusal.message.replacen(plan_id, "ID", 1);
            ProtocolError { message, ..refusal }
        };
        for method in [
            "plan.get",
            "items.list",
            "schedule.get",
            "journal.list",
            "decisions.list",
        ] {
            let absent = refused(&s.bot, method, "plan_nope").await;
            assert_eq!(absent.code, "PLAN_NOT_FOUND");
            // The owner's not-found for a missing plan is the model's own; the bot's must match it.
            assert_eq!(absent, refused(&s.owner, method, "plan_nope").await);
            for hidden in [s.other.id.as_str(), "billing"] {
                assert_eq!(refused(&s.bot, method, hidden).await, absent);
            }
        }
        let records = s.audit.records.borrow();
        assert!(records.iter().any(|r| r.reason.as_deref() == Some("plan-not-visible")));
    });
}

#[test]
fn decides_on_its_plan_and_on_no_other() {
    run(async {
        let s = Setup::new().await;
        // The grant alone: each call is then checked against the plan it names.
        for method in ["decisions.decide", "risks.update"] {
            s.authorizer.check_operation(&s.bot, method, true, &meta()).unwrap();
        }
        let billing = s.f.plan.require_plan("billing").await.unwrap();
        let journal = s.f.plan.journal_of(&billing.id).await.unwrap();
        let types: Vec<Json> = journal.iter().map(|event| to_value(event)["type"].clone()).collect();
        assert_eq!(types, ["plan.created", "request.linked"]);
    });
}

#[test]
fn never_sees_a_run_id_outside_its_run_scope_in_items_claims_or_the_journal() {
    run(async {
        let s = Setup::new().await;
        let items = s.items(&s.bot).await;
        // run-metrics is no run the bot started: its id is withheld wherever an item would carry it.
        let metrics = item(&items, "auth-metrics");
        assert_eq!(metrics.get("runId"), None);
        assert_eq!(metrics.get("claim"), None);
        assert_eq!(metrics["status"], "in-progress");
        // run-mine is the bot's own, and stays.
        assert_eq!(item(&items, "auth-api")["claim"], json!({ "runId": "run-mine" }));
        assert!(!stringify(&items).contains("run-metrics"));

        // The owner sees both, unchanged.
        let full = s.items(&s.owner).await;
        let both = json!({ "runId": "run-metrics", "claim": { "runId": "run-metrics" } });
        assert_includes(item(&full, "auth-metrics"), both);

        let journal = s.journal(&s.bot).await;
        let owners = s.journal(&s.owner).await;
        assert!(stringify(&owners).contains("run-metrics"));
        assert!(!stringify(&journal).contains("run-metrics"));
        // Redaction removes ids, never entries or cursors.
        let entries = journal["entries"].as_array().unwrap();
        let seqs = |entries: &[Json]| entries.iter().map(|entry| entry["seq"].clone()).collect::<Vec<_>>();
        assert_eq!(seqs(entries), seqs(owners["entries"].as_array().unwrap()));
        assert_eq!(journal["lastSeq"], owners["lastSeq"]);
        let metrics = json!(s.f.ids["auth-metrics"]);
        let update = entries
            .iter()
            .find(|entry| entry["type"] == "work-item.updated" && entry["payload"]["workItemId"] == metrics)
            .unwrap();
        assert_eq!(update["payload"]["changes"], json!({ "status": "in-progress" }));
        let summary = update["summary"].as_str().unwrap();
        assert!(summary.contains("(hidden run)"), "{summary}");
    });
}

#[test]
fn is_not_told_what_an_items_hidden_run_is_waiting_on() {
    run(async {
        let s = Setup::new().await;
        let answer = s.explain(&s.bot).await;
        assert!(answer["lines"].is_array());
        assert!(s.watch.logs.borrow().is_empty());
        s.explain(&s.owner).await;
        assert_eq!(*s.watch.logs.borrow(), ["run-metrics"]);
    });
}

#[test]
fn sees_every_run_id_when_its_run_scope_is_unrestricted() {
    run(async {
        let s = Setup::new().await;
        let lead = principal("lead", PresetName::Operator.permissions(), sso_only(RunScope::All));
        let items = s.items(&lead).await;
        assert_eq!(item(&items, "auth-metrics")["runId"], "run-metrics");
        let billing = s.refused(&lead, "plan.get", json!({ "planId": "billing" })).await;
        assert_eq!(billing.code, "PLAN_NOT_FOUND");
        // Its runs are not narrowed by the plan list.
        s.call(&lead, "runs.get", json!({ "runId": "run-mine" })).await.unwrap();
    });
}

#[test]
fn sees_no_run_id_at_all_without_runs_read_whatever_its_run_scope() {
    run(async {
        let s = Setup::new().await;
        // Plan grants alone, over every run: still not a run reader.
        let planner = principal("planner", PLAN_GRANTS, sso_only(RunScope::All));
        let items = stringify(&s.items(&planner).await);
        assert!(!items.contains("run-metrics"));
        assert!(!items.contains("run-mine"));
        let journal = stringify(&s.journal(&planner).await);
        assert!(!journal.contains("run-metrics"));
        s.explain(&planner).await;
        assert!(s.watch.logs.borrow().is_empty());
        // The same holds for an unrestricted principal with plan.read and no runs.read.
        let everything = PresetName::Viewer.scope();
        let reader = principal("reader", [Permission::PlanRead], everything);
        let all = stringify(&s.items(&reader).await);
        assert!(!all.contains("run-metrics"));
    });
}

#[test]
fn receives_plan_changed_only_for_its_plan() {
    run(async {
        let s = Setup::new().await;
        let allows = async |who: &Principal, plan_id: &str| {
            let params = json!({ "planId": plan_id });
            let allowed = s.authorizer.allows_notification(who, PLAN_CHANGED, &params);
            allowed.await.unwrap()
        };
        let viewer = of_preset("viewer", PresetName::Viewer);
        assert!(allows(&s.bot, &s.f.plan_id).await);
        assert!(!allows(&s.bot, &s.other.id).await);
        assert!(!allows(&s.bot, "plan_nope").await);
        assert!(allows(&viewer, &s.other.id).await);
        // A restricted principal that names no plans still gets none.
        let mut client = of_preset("client", PresetName::Client);
        client.permissions.insert(Permission::PlanRead);
        assert!(!allows(&client, &s.f.plan_id).await);
    });
}

#[test]
fn opens_no_workspace_wide_path_and_is_told_only_about_the_plan_methods_it_may_use() {
    run(async {
        let s = Setup::new().await;
        for method in ["requests.submit", "operator.submitRequest", "config.get", "agents.list"] {
            assert_eq!(s.operation_refused(&s.bot, method), "AUTH_FORBIDDEN", "{method}");
        }
        // A linked work item needs the workspace plan grants, which a plan list does not give.
        let start = json!({ "workflowId": "sdlc-item", "workItemId": "wi-1", "vars": {} });
        assert_eq!(s.refused(&s.bot, "runs.start", start).await.code, "AUTH_FORBIDDEN");
        let hello = json!({ "protocol": { "major": 2, "minor": 0 }, "client": "test/0" });
        let hello = s.call(&s.bot, "hello", hello).await.unwrap();
        let capabilities = strings(&hello["capabilities"]);
        assert!(capabilities.contains(&"plan.read"), "{capabilities:?}");
        assert!(capabilities.contains(&"plan.write"), "{capabilities:?}");
        let methods = strings(&hello["methods"]);
        assert!(methods.contains(&"plans.list"), "{methods:?}");
        assert!(methods.contains(&"plan.get"), "{methods:?}");

        // The same client without a plan list keeps the #328 rule: no plan method at all.
        let mut client = of_preset("client", PresetName::Client);
        client.permissions.extend(PLAN_GRANTS);
        assert_eq!(s.operation_refused(&client, "plans.list"), "AUTH_FORBIDDEN");
    });
}
