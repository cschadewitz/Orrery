//! From packages/daemon/test/operator-mutation-composition.test.ts: the operator's methods over the
//! admission services, the control model and the guard. Requests go through the submission service of
//! these suites.

use std::cell::Cell;
use std::rc::Rc;

use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_auth::credentials::Issued;
use orrery_auth::principal::PresetName;
use orrery_base::{Json, Promise, Resolver, Result, json};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions, never_attached};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::request_submission::{ExecuteRun, RequestSubmissionModel, RequestSubmissionOptions};
use orrery_js::json::stringify;
use orrery_model::HumanInputRequest;
use orrery_reads::presentation_revision;
use orrery_run::live_input::LiveExecution as _;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_store::{LeaseRequest, execution_events, file_stores};
use orrery_testkit::{assert_includes, local, settle};
use pretty_assertions::assert_eq;

use crate::support::launches::{claims, generate};
use crate::support::operator::{Desk, INSTANCE, Installed, WORKSPACE, target};
use crate::support::people::{People, preset};
use crate::support::runs::{Runs, of_type, options, workflow};
use crate::support::runtime::{control, runtime_in};
use crate::support::submissions::Submissions;
use crate::support::{code, refusal};

const PROGRAM: &str = "
id: program
name: Program
version: '1'
inputSchema:
  unknown: allow
  fields:
    request: { type: object }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
";
const REVIEW: &str = r#"
id: review
name: Review
version: "1"
start: start
nodes:
  start: {type: start}
  gate: {type: gate, question: Continue?, options: [approve, reject]}
  end: {type: end}
edges: [{from: start, to: gate}, {from: gate, to: end, when: "choice == 'approve'"}, {from: gate, to: end, when: "choice == 'reject'"}]
"#;

struct Fixture {
    desk: Rc<Desk>,
    /// The workflow as its preflight showed it.
    command: Json,
    owner: Issued,
    viewer: Issued,
    runs: Rc<Runs>,
    people: People,
    dispatches_requests: Rc<Cell<bool>>,
    first_execution: Promise<()>,
}

/// Drives runs for the models, and tells when the first is done.
fn worker(runs: &Rc<Runs>, runtime: &Rc<DaemonExecutionRuntime>) -> (ExecuteRun, Promise<()>) {
    let (first, executed): (Promise<()>, Resolver<()>) = Promise::with_resolver();
    let (runs, runtime) = (runs.clone(), runtime.clone());
    let execute: ExecuteRun = Rc::new(move |run_id, authority| {
        let (runs, runtime, executed) = (runs.clone(), runtime.clone(), executed.clone());
        Box::pin(async move {
            let run = Box::new(|| runs.run(&run_id));
            runtime.with_resume_authority(&run_id, authority, run).await?;
            executed.resolve(());
            Ok(())
        })
    });
    (execute, first)
}

async fn fixture(installed: bool, workflow_id: &str) -> Fixture {
    let people = People::new();
    let stores = file_stores(&people.dir.path().to_string_lossy(), None, None).unwrap();
    let mut options = options(stores, [workflow(PROGRAM), workflow(REVIEW)]);
    options.human_input = Some(Rc::new(orrery_run::human_input::PausingHumanInput));
    let runs = Runs::new(options);
    let config = json!({ "agents": [], "program": { "workflow": "program", "itemWorkflow": "program" } });
    let generations = generate(&runs, config).await;
    let runtime = runtime_in(WORKSPACE, INSTANCE, runs.clone(), &people);
    runs.engine.live_input.set(Some(runtime.clone()));
    runs.engine.admission_execution.set(Some(runtime.clone()));
    let claims = claims(&people.dir, runs.stores().execution.clone());
    let submissions = Submissions::new(runs.stores(), generations.clone(), claims.clone());
    let direct = DirectAdmissionService::new(runs.stores().clone(), claims.clone(), generations.clone());
    let (execute, first_execution) = worker(&runs, &runtime);
    let dispatches_requests = Rc::new(Cell::new(true));
    let (dispatches, unattached) = (dispatches_requests.clone(), runs.clone());
    let checked = runtime.clone();
    let requests = RequestSubmissionModel::new(RequestSubmissionOptions {
        runtime_activity: None,
        orchestrator: None,
        service: submissions.clone(),
        retries: Some(submissions.clone()),
        execute: execute.clone(),
        check_resume_authority: Some(Rc::new(move |run_id, authority| {
            let runtime = checked.clone();
            Box::pin(async move { runtime.check_resume_authority(&run_id, authority).await })
        })),
        execution_failed: Rc::new(|_, _| {}),
        should_dispatch: Some(Rc::new(move |run_id| {
            let (dispatches, runs) = (dispatches.get(), unattached.clone());
            Box::pin(async move { Ok(dispatches && never_attached(&*runs, &run_id).await?) })
        })),
    });
    let admissions = AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: None,
        claims,
        requests: submissions,
        direct: Rc::new(direct.unwrap()),
        checkpoints: None,
        orchestrator: runs.clone(),
        execute,
        check_resume_authority: None,
        execution_failed: Rc::new(|_, _| {}),
    });
    let models = Installed {
        requests: installed.then(|| Rc::new(requests)),
        admissions: installed.then(|| Rc::new(admissions)),
        ..Installed::default()
    };
    let desk = Desk::open(runs.clone(), &control(runs.clone()), &people, models);
    let selection = LaunchSelection::workflow(workflow_id);
    let launch = generations.capture_launch(selection).await.unwrap();
    let shown = launch.workflow();
    let command = json!({
        "workflowId": shown.id,
        "workflowVersion": shown.version,
        "expectedWorkflowRevision": shown.revision,
        "expectedConfigGeneration": launch.generation_id(),
        "vars": {},
    });
    Fixture {
        desk,
        command,
        owner: people.issue(preset("owner", PresetName::Owner)).await,
        viewer: people.issue(preset("viewer", PresetName::Viewer)).await,
        runs,
        people,
        dispatches_requests,
        first_execution,
    }
}

impl Fixture {
    async fn call(&self, name: &str, params: Json) -> Result<Json> {
        self.desk.call(&self.owner, name, params).await
    }

    async fn admit(&self, key: &str) -> Json {
        let params = json!({ "target": target(), "command": self.command, "retry": { "idempotencyKey": key } });
        self.call("operator.admitRun", params).await.unwrap()
    }

    async fn admission(&self, receipt: &Json) -> Result<Json> {
        let params = json!({ "target": target(), "operationId": receipt["operationId"] });
        self.call("operator.admission", params).await
    }

    fn request(&self, title: &str, body: &str, key: &str) -> Json {
        let mut command = self.command.clone();
        command["title"] = json!(title);
        command["body"] = json!(body);
        json!({ "target": target(), "command": command, "retry": { "idempotencyKey": key } })
    }

    async fn count(&self, run_id: &str, kind: &str) -> usize {
        of_type(&self.runs.log(run_id).await, kind).len()
    }
}

/// `value` as a replay of it is answered.
fn replayed(value: &Json) -> Json {
    let mut value = value.clone();
    value["replayed"] = json!(true);
    value
}

#[test]
fn installs_only_real_services_and_filters_their_alias_discovery_by_current_grants() {
    local(async {
        let absent = fixture(false, "program").await;
        for missing in [
            "operator.admitRun",
            "operator.submitRequest",
            "operator.revise",
            "operator.continueRun",
        ] {
            assert!(!absent.desk.methods().contains_key(missing), "{missing}");
        }
        let f = fixture(true, "program").await;
        let (owned, viewed) = (f.desk.permitted(&f.owner), f.desk.permitted(&f.viewer));
        for name in ["operator.admitRun", "operator.submitRequest"] {
            assert!(owned.iter().any(|own| own == name), "{owned:?}");
        }
        for name in ["operator.admitRun", "operator.submitRequest", "operator.answer"] {
            assert!(!viewed.iter().any(|own| own == name), "{viewed:?}");
        }
        let malformed = json!({ "malformed": true });
        let refused = f.desk.call(&f.viewer, "operator.admitRun", malformed).await;
        assert_eq!(code(refused), "AUTH_FORBIDDEN");
    });
}

#[test]
fn preserves_actual_direct_and_request_retry_receipts_conflicts_and_authorized_lookups() {
    local(async {
        let f = fixture(true, "program").await;
        let first = f.admit("direct-key").await;
        let accepted = json!({ "state": "resolved", "replayed": false, "result": { "state": "accepted" } });
        assert_includes(&first, accepted.clone());
        assert_eq!(f.admit("direct-key").await, replayed(&first));
        assert!(!stringify(&first).contains("direct-key"));
        let inspected = f.admission(&first).await.unwrap();
        let found = json!({ "state": "resolved", "operationId": first["operationId"] });
        assert_includes(&inspected, found);
        let mut changed = f.command.clone();
        changed["vars"] = json!({ "changed": true });
        let conflicting = json!({
            "target": target(),
            "command": changed,
            "retry": { "idempotencyKey": "direct-key" },
        });
        assert_eq!(code(f.call("operator.admitRun", conflicting).await), "RETRY_CONFLICT");
        let params = f.request("Operator request", "Synthetic task", "request-key");
        let request = f.call("operator.submitRequest", params.clone()).await.unwrap();
        assert_includes(&request, accepted);
        assert!(request["result"]["requestId"].is_string());
        let again = f.call("operator.submitRequest", params).await.unwrap();
        assert_eq!(again, replayed(&request));
        let inspected = f.admission(&request).await.unwrap();
        let found = json!({ "state": "resolved", "operationId": request["operationId"] });
        assert_includes(&inspected, found);
        assert!(inspected["result"]["requestId"].is_string());
    });
}

#[test]
fn rejects_changed_targets_before_admission_and_revoked_credentials_on_receipt_reads() {
    local(async {
        let f = fixture(true, "program").await;
        let mut elsewhere = target();
        elsewhere["instanceId"] = json!("33333333-3333-4333-8333-333333333333");
        let params = json!({
            "target": elsewhere,
            "command": f.command,
            "retry": { "idempotencyKey": "untouched" },
        });
        assert_eq!(code(f.call("operator.admitRun", params).await), "RUN_STATE");
        assert!(f.runs.list_runs().await.unwrap().is_empty());
        let receipt = f.admit("untouched").await;
        f.people.revoke(&f.owner).await;
        assert_eq!(code(f.admission(&receipt).await), "AUTH_INVALID");
    });
}

fn decision(run_id: &str, input: &HumanInputRequest) -> Json {
    json!({
        "lifetime": "durable",
        "runId": run_id,
        "requestId": input.id,
        "stepRunId": input.step_run_id,
        "optionId": "approve",
        "note": "Private ordinary rationale",
        "resume": false,
    })
}

#[test]
fn ordinary_answers_retain_exact_step_identity_explicit_lease_refusal_note_and_no_resume_semantics() {
    local(async {
        let f = fixture(true, "review").await;
        let admitted = f.admit("gate-run").await;
        assert_eq!(admitted["result"]["state"], "accepted");
        let run_id = admitted["result"]["runId"].as_str().unwrap();
        // An admission is answered once it is durable, before its run has parked.
        f.first_execution.clone().await;
        let input = f.runs.pending_inputs(Some(run_id), None).await.unwrap().remove(0);
        let command = json!({ "target": target(), "decision": decision(run_id, &input) });
        let mut wrong = command.clone();
        wrong["decision"]["stepRunId"] = json!("wrong");
        assert_eq!(code(f.call("operator.answer", wrong).await), "RUN_STATE");
        let leases = &f.runs.stores().leases;
        let request = LeaseRequest {
            resource: format!("run:{run_id}"),
            holder: "external-writer".to_owned(),
            ..LeaseRequest::default()
        };
        let lease = leases.acquire(request).await.unwrap();
        let refused = refusal(f.call("operator.answer", command.clone()).await);
        assert_eq!(refused.code, "RUN_LEASED_ELSEWHERE");
        leases.release(&lease).await.unwrap();
        assert_eq!(f.count(run_id, "human.answered").await, 0);
        let receipt = f.call("operator.answer", command).await.unwrap();
        assert_includes(&receipt, json!({ "runId": run_id, "requestId": input.id }));
        assert_eq!(f.count(run_id, "human.answered").await, 1);
        assert_eq!(f.count(run_id, "run.resumed").await, 0);
        let events = f.runs.log(run_id).await;
        let restored = execution_events(events, &*f.runs.stores().execution).await.unwrap();
        let answered = json!([{ "payload": { "note": "Private ordinary rationale" } }]);
        assert_includes(&of_type(&restored, "human.answered"), answered);
        let cancel = json!({ "target": target(), "runId": run_id, "reason": "Synthetic cancellation" });
        let cancelled = f.call("operator.cancel", cancel).await.unwrap();
        assert_includes(&cancelled, json!({ "runId": run_id }));
        assert_eq!(f.count(run_id, "run.cancelled").await, 1);
    });
}

/// A run of `review` that waits for an answer, with its question.
async fn reviewed(f: &Fixture) -> (String, HumanInputRequest) {
    let admitted = f.admit("gate-run").await;
    let run_id = admitted["result"]["runId"].as_str().unwrap().to_owned();
    f.first_execution.clone().await;
    let input = f.runs.pending_inputs(Some(&run_id), None).await.unwrap().remove(0);
    (run_id, input)
}

#[test]
fn withholds_what_an_action_did_from_a_credential_that_was_revoked_while_it_ran() {
    local(async {
        let f = fixture(true, "review").await;
        let (run_id, _) = reviewed(&f).await;
        let (credentials, owner) = (f.people.credentials.clone(), f.owner.credential.id.clone());
        f.runs.cancelled.once(move |_, cancel| {
            let (credentials, owner) = (credentials.clone(), owner.clone());
            async move {
                cancel.await?;
                assert!(credentials.revoke(&owner).await?);
                Ok(())
            }
        });
        let cancel = json!({ "target": target(), "runId": run_id });
        assert_eq!(code(f.call("operator.cancel", cancel).await), "AUTH_INVALID");
        assert_eq!(f.count(&run_id, "run.cancelled").await, 1);
    });
}

#[test]
fn an_answer_to_what_was_shown_checks_the_credential_again_under_the_writer_lease() {
    local(async {
        for revoked in [true, false] {
            let f = fixture(true, "review").await;
            let (run_id, input) = reviewed(&f).await;
            let (credentials, owner) = (f.people.credentials.clone(), f.owner.credential.id.clone());
            f.runs.answered.once(move |_, accept| {
                let (credentials, owner) = (credentials.clone(), owner.clone());
                async move {
                    if revoked {
                        assert!(credentials.revoke(&owner).await?);
                    }
                    accept.await
                }
            });
            let mut decision = decision(&run_id, &input);
            decision["presentationRevision"] = json!(presentation_revision(&input));
            let answer = json!({ "target": target(), "decision": decision });
            let answered = f.call("operator.answer", answer).await;
            if revoked {
                assert_eq!(code(answered), "AUTH_INVALID");
            } else {
                answered.unwrap();
            }
            let expected = if revoked { 0 } else { 1 };
            assert_eq!(f.count(&run_id, "human.answered").await, expected);
        }
    });
}

#[test]
fn request_inspection_never_attaches_and_explicit_reconciliation_reuses_one_accepted_run() {
    local(async {
        let f = fixture(true, "program").await;
        f.dispatches_requests.set(false);
        let params = f.request("Recover", "Task", "recover-request");
        let receipt = f.call("operator.submitRequest", params).await.unwrap();
        assert_eq!(receipt["result"]["state"], "accepted");
        let run_id = receipt["result"]["runId"].as_str().unwrap();
        settle().await;
        f.admission(&receipt).await.unwrap();
        assert_eq!(f.count(run_id, "run.started").await, 0);
        f.dispatches_requests.set(true);
        let reconcile = json!({ "target": target(), "operationId": receipt["operationId"] });
        let reconciled = f.call("operator.reconcileAdmission", reconcile.clone()).await.unwrap();
        let same = json!({
            "state": "resolved",
            "operationId": receipt["operationId"],
            "result": receipt["result"],
        });
        assert_includes(&reconciled, same);
        f.first_execution.clone().await;
        assert_eq!(f.count(run_id, "run.completed").await, 1);
        f.call("operator.reconcileAdmission", reconcile).await.unwrap();
        settle().await;
        assert_eq!(f.count(run_id, "run.started").await, 1);
    });
}
