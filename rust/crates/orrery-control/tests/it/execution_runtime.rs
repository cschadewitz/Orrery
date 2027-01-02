//! From packages/daemon/test/execution-runtime.test.ts: the runtime reads sealed ancestry,
//! independently of who answers.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_admission::admission_execution::*;
use orrery_auth::credentials::{IssueOptions, Issued};
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Promise, Result, json};
use orrery_control::control::AnswerCall;
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_model::*;
use orrery_protocol::{InputsAnswerParams, RunsResumeParams};
use orrery_run::human_input::{HumanInputKind, HumanInputPending, HumanInputPort};
use orrery_run::live_input::*;
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl, StartRunOptions};
use orrery_store::{EventRange, memory_stores};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::asks::{Ask, ask, query};
use crate::support::code;
use crate::support::people::{self, People, Responder, Resumer, actor_of, granted, scope};
use crate::support::runs::{Runs, of_type, options, request, workflow};
use crate::support::runtime::{Attachments, control, runtime};
use crate::support::seam::Latch;
use crate::support::stores::Watched;

const VISIBLE: &str = "
id: visible
name: Visible
start: s
nodes:
  s: {type: start}
  gate: {type: gate, question: Continue?, options: [yes, no]}
  end: {type: end}
edges: [{from: s, to: gate}, {from: gate, to: end}]
";
const PRIVATE_CHILD: &str = "
id: private-child
name: Child
start: end
nodes: {end: {type: end}}
edges: []
";

struct Fixture {
    stores: Watched,
    people: People,
    original: Issued,
    actor: MutationActor,
    orchestrator: Rc<Runs>,
    runtime: Rc<DaemonExecutionRuntime>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.runtime.close();
    }
}

fn alice() -> IssueOptions {
    use Permission::*;
    granted(
        "alice",
        &[RunsStart, RunsRead, RunsControl, InputsAnswer],
        scope("visible", RunScope::Owned),
    )
}

async fn fixture(credential: IssueOptions) -> Fixture {
    let stores = Watched::over(memory_stores(None));
    let people = People::new();
    let original = people.issue(credential).await;
    let orchestrator = Runs::new(options(
        stores.stores.clone(),
        [workflow(VISIBLE), workflow(PRIVATE_CHILD)],
    ));
    Fixture {
        actor: actor_of(&original),
        runtime: runtime(orchestrator.clone(), &people),
        stores,
        people,
        original,
        orchestrator,
    }
}

impl Fixture {
    async fn root(&self) -> String {
        self.root_of(self.actor.clone()).await
    }

    async fn root_of(&self, actor: MutationActor) -> String {
        let principal = actor.principal_id.clone();
        let id = self.orchestrator.start("visible", Some(actor)).await.unwrap();
        self.people.own(&id, &principal).await;
        id
    }

    async fn child(&self, parent: &str, step: Option<&str>, actor: Option<MutationActor>) -> String {
        let options = StartRunOptions {
            workflow_id: Some("private-child".to_owned()),
            parent_run_id: Some(parent.to_owned()),
            parent_step_run_id: step.map(str::to_owned),
            actor,
            ..StartRunOptions::default()
        };
        self.orchestrator.start_run(options, None).await.unwrap()
    }

    /// A run that the Request `request` was admitted as.
    async fn request_run(&self) -> String {
        self.stores.stores.requests.put(request("request")).await.unwrap();
        let options = StartRunOptions {
            workflow_id: Some("visible".to_owned()),
            actor: Some(self.actor.clone()),
            request_id: Some("request".to_owned()),
            request_admission_id: Some("admission".to_owned()),
            ..StartRunOptions::default()
        };
        let id = self.orchestrator.start_run(options, None).await.unwrap();
        self.people.own(&id, "alice").await;
        id
    }

    /// Another orchestrator over the same runs, with this live input.
    fn runner(&self, live: Rc<dyn LiveExecution>) -> Rc<Runs> {
        let workflows = [workflow(VISIBLE), workflow(PRIVATE_CHILD)];
        let mut options = options(self.stores.stores.clone(), workflows);
        options.live_input = Some(live);
        Runs::new(options)
    }

    fn signal(&self, run_id: &str) -> AbortSignal {
        self.runtime.execution_signal(run_id)
    }

    async fn refused(&self, run_id: &str) {
        let refused = self.runtime.prepare_execution(run_id).await.unwrap_err();
        assert_eq!(refused.code(), "RUN_STATE");
        assert!(self.signal(run_id).aborted());
    }
}

fn live_ask(f: &Fixture, run_id: &str, request_id: &str) -> Ask {
    ask(f.runtime.port(), f.signal(run_id), run_id, request_id)
}

/// Change the start of every run as it is read from the public log.
fn substitute(f: &Fixture, change: impl Fn(&mut OrreryEvent) + 'static) {
    f.stores.events.rewrite(move |mut event| {
        if matches!(event.payload, OrreryEventPayload::RunCreated(_)) {
            change(&mut event);
        }
        event
    });
}

fn created(event: &mut OrreryEvent) -> &mut RunCreated {
    match &mut event.payload {
        OrreryEventPayload::RunCreated(created) => created,
        other => panic!("not the start of a run: {other:?}"),
    }
}

#[test]
fn restores_the_protected_root_actor_before_binding_instead_of_trusting_a_substituted_public_projection() {
    local(async {
        let f = fixture(alice()).await;
        let id = f.root().await;
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let start = f.stores.stores.events.read_range(&id, first).await.unwrap().remove(0);
        assert_includes(
            &start,
            json!({
                "type": "run.created",
                "payload": { "actor": { "principalId": f.actor.principal_id }, "executionInputsStored": true },
            }),
        );
        let payload = start.execution_payload_ref.clone().unwrap();
        substitute(&f, |event| {
            created(event).actor = Some(people::actor("substituted", "substituted"))
        });
        f.stores.execution.get_payloads.forget();
        f.runtime.prepare_execution(&id).await.unwrap();
        let read = (id.clone(), payload, "run.created".to_owned());
        assert!(f.stores.execution.get_payloads.calls().concat().contains(&read));
        assert!(!f.signal(&id).aborted());
        let pending = live_ask(&f, &id, "permission");
        f.runtime.close();
        pending.expired().await;
    });
}

#[test]
fn children_and_grandchildren_inherit_the_sealed_root_actor_owner_workflow_scope_and_revocation() {
    local(async {
        let f = fixture(alice()).await;
        let root = f.root().await;
        let untrusted = people::actor("untrusted-child", "unknown");
        let child = f.child(&root, Some("spawn"), Some(untrusted)).await;
        let grandchild = f.child(&child, Some("spawn-again"), None).await;
        assert_eq!(f.people.ownership.owner(&child).unwrap(), None);
        assert_eq!(f.people.ownership.owner(&grandchild).unwrap(), None);
        let all = [&root, &child, &grandchild];
        for id in all {
            f.runtime.prepare_execution(id).await.unwrap();
            assert!(!f.signal(id).aborted());
        }
        let pending = live_ask(&f, &grandchild, "permission");
        let expired: Rc<RefCell<Vec<LiveDecisionTarget>>> = Rc::default();
        let seen = expired.clone();
        let _listening = f
            .runtime
            .port()
            .on_invalidated(move |target| seen.borrow_mut().push(target.clone()));
        f.people.revoke(&f.original).await;
        for id in all {
            assert!(f.signal(id).aborted());
        }
        assert_eq!(pending.result.clone().await.unwrap(), None);
        assert_eq!(*expired.borrow(), std::slice::from_ref(&pending.target));
        pending.expired().await;
    });
}

#[test]
fn refuses_execution_attachment_and_fresh_live_callbacks() {
    for reason in [
        "revoked",
        "other owner",
        "missing owner",
        "wrong principal",
        "wrong scope",
        "missing start grant",
    ] {
        local(async {
            let mut credential = alice();
            match reason {
                "wrong scope" => credential.scope = Some(scope("other", RunScope::Owned)),
                "missing start grant" => credential.permissions = Some(vec![Permission::RunsRead]),
                _ => {}
            }
            let f = fixture(credential).await;
            let mut actor = f.actor.clone();
            if reason == "wrong principal" {
                actor.principal_id = "bob".to_owned();
            }
            let id = f.root_of(actor).await;
            if reason == "revoked" {
                f.people.revoke(&f.original).await;
            }
            if reason == "other owner" || reason == "missing owner" {
                f.people.ownership.forget(&id, "alice").unwrap();
                f.people.ownership.settle().await;
                if reason == "other owner" {
                    f.people.own(&id, "bob").await;
                }
            }
            f.refused(&id).await;
            let refused = live_ask(&f, &id, "permission");
            assert_eq!(refused.result.clone().await.unwrap(), None, "{reason}");
            let port = f.runtime.port();
            assert_eq!(port.inspect(&refused.target), LiveInputState::Expired);
            assert!(refused.owner.emitted.borrow().is_empty());
            let live = refused.query.live.borrow().clone().unwrap();
            let decision = query(&id, "permission", HumanInputKind::Decision, live);
            let parked = port.ask(decision).unwrap().await.unwrap_err();
            assert!(parked.attached::<HumanInputPending>().is_some(), "{parked:?}");
        });
    }
}

#[test]
fn revalidates_a_live_origins_changed_scope_or_grant_immediately_without_waiting_for_polling() {
    for change in [
        json!({ "scope": { "workflows": ["other"], "runs": "owned" } }),
        json!({ "permissions": ["runs.read"] }),
    ] {
        local(async {
            let f = fixture(alice()).await;
            let id = f.root().await;
            f.runtime.prepare_execution(&id).await.unwrap();
            let pending = live_ask(&f, &id, "permission");
            f.people.amend(&f.original.credential.id, change.clone());
            assert!(f.signal(&id).aborted(), "{change}");
            pending.expired().await;
        });
    }
}

#[test]
fn attributes_an_answer_to_its_responder_without_replacing_the_original_execution_identity() {
    local(async {
        let f = fixture(alice()).await;
        let bob = f.people.issue(people::preset("bob", PresetName::Operator)).await;
        let id = f.root().await;
        f.runtime.prepare_execution(&id).await.unwrap();
        let first = live_ask(&f, &id, "first");
        let responder = Responder::new(actor_of(&bob));
        let answer = LiveAnswer {
            target: first.target.clone(),
            option_id: "allow".to_owned(),
            note: None,
            standing: false,
        };
        let port = f.runtime.port();
        port.answer(answer, &*responder, None).await.unwrap();
        assert_eq!(first.result.await.unwrap().as_deref(), Some("allow"));
        let emitted = first.owner.emitted.borrow().clone();
        let [answered] = &emitted[..] else {
            panic!("{emitted:?}")
        };
        let OrreryEventPayload::HumanAnswered(answered) = &answered.payload else {
            panic!("{answered:?}")
        };
        assert_eq!(answered.actor.as_ref(), Some(&responder.actor));
        let next = live_ask(&f, &id, "next");
        f.people.revoke(&bob).await;
        assert!(!f.signal(&id).aborted());
        assert_eq!(port.inspect(&next.target), LiveInputState::Pending);
        f.people.revoke(&f.original).await;
        assert!(f.signal(&id).aborted());
        next.expired().await;
    });
}

#[test]
fn requires_plan_write_only_for_request_admitted_origins_restoring_the_protected_correlation() {
    local(async {
        let f = fixture(alice()).await;
        let ordinary = f.root().await;
        f.runtime.prepare_execution(&ordinary).await.unwrap();
        assert!(!f.signal(&ordinary).aborted());
        let request_run = f.request_run().await;
        f.refused(&request_run).await;
        let permissions = [Permission::RunsStart, Permission::PlanWrite];
        let operator = fixture(granted("alice", &permissions, scope("*", RunScope::All))).await;
        let permitted = operator.request_run().await;
        operator.runtime.prepare_execution(&permitted).await.unwrap();
        assert!(!operator.signal(&permitted).aborted());
    });
}

fn yes(run_id: &str, request_id: &str) -> InputsAnswerParams {
    InputsAnswerParams {
        run_id: Some(run_id.to_owned()),
        resume: true,
        ..InputsAnswerParams::new(request_id.to_owned(), "yes".to_owned())
    }
}

fn acting(actor: &MutationActor) -> AnswerCall {
    AnswerCall {
        actor: Some(actor.clone()),
        ..AnswerCall::default()
    }
}

async fn status(runs: &Runs, run_id: &str) -> RunStatus {
    runs.get_state(run_id).await.unwrap().run.status
}

#[test]
fn keeps_actorless_legacy_work_conservative_without_borrowing_the_current_responders_authority() {
    local(async {
        let f = fixture(alice()).await;
        let id = f.orchestrator.start("visible", None).await.unwrap();
        f.people.own(&id, "alice").await;
        f.runtime.prepare_execution(&id).await.unwrap();
        live_ask(&f, &id, "permission").expired().await;
        assert!(f.signal(&id).aborted());
        let runner = f.runner(f.runtime.clone());
        assert_eq!(runner.run(&id).await.unwrap().run.status, RunStatus::Paused);
        let gate = runner.pending_inputs(Some(&id), None).await.unwrap().remove(0);
        let control = control(runner.clone());
        control
            .answer_input(yes(&id, &gate.id), acting(&f.actor))
            .await
            .unwrap();
        assert_eq!(status(&runner, &id).await, RunStatus::Completed);
        assert!(of_type(&runner.log(&id).await, "run.cancelled").is_empty());
    });
}

#[test]
fn prepares_under_the_real_lease_releases_after_parking_and_recovers_a_durable_gate_after_bootstrap_rotation() {
    local(async {
        let credential = IssueOptions {
            scope: Some(scope("*", RunScope::All)),
            bootstrap: true,
            ..alice()
        };
        let f = fixture(credential).await;
        let id = f.root().await;
        let signals: Rc<RefCell<Vec<bool>>> = Rc::default();
        let live = Attachments::of(&f.runtime);
        let (seen, orchestrator, runtime) = (signals.clone(), f.orchestrator.clone(), f.runtime.clone());
        live.prepare.always(move |run_id, prepare| {
            let (seen, orchestrator, runtime) = (seen.clone(), orchestrator.clone(), runtime.clone());
            async move {
                let leases = orchestrator.list_leases().await?;
                assert!(leases.iter().any(|lease| lease.run_id == run_id && !lease.lapsed));
                prepare.await?;
                seen.borrow_mut().push(runtime.execution_signal(&run_id).aborted());
                Ok(())
            }
        });
        let runner = f.runner(live.clone());
        assert_eq!(runner.run(&id).await.unwrap().run.status, RunStatus::Paused);
        assert_eq!(live.prepare.calls(), std::slice::from_ref(&id));
        assert_eq!(*live.released.borrow(), std::slice::from_ref(&id));
        assert!(runner.list_leases().await.unwrap().is_empty());
        let gate = runner.pending_inputs(Some(&id), None).await.unwrap().remove(0);
        assert_eq!(gate.kind, HumanInputRequestKind::Decision);
        let owner = people::preset("alice", PresetName::Owner);
        let token = f.people.dir.join("token");
        let next = f.people.credentials.bootstrap(owner, &token).await.unwrap();
        assert!(f.people.credentials.current(&next).is_ok());
        let resumed = people::actor("alice", &next);
        assert!(of_type(&runner.log(&id).await, "human.answered").is_empty());
        let control = control(runner.clone());
        let refused = control.answer_input(yes(&id, &gate.id), acting(&resumed)).await;
        let refused = refused.unwrap_err();
        assert_eq!(refused.code(), "RUN_STATE");
        let details = json!({ "answerRecorded": true, "executionResumeRequired": true });
        assert_includes(&refused.details(), details);
        assert_eq!(status(&runner, &id).await, RunStatus::Paused);
        let authority = Resumer::new(resumed.clone());
        let resume = RunsResumeParams { run_id: id.clone() };
        control.resume_run(resume, Some(authority.clone())).await.unwrap();
        assert_eq!(authority.authorize.count(), 2);
        assert_eq!(status(&runner, &id).await, RunStatus::Completed);
        assert_eq!(*signals.borrow(), [false, false]);
        assert_eq!(live.prepare.count(), 2);
        assert_eq!(live.released.borrow().len(), 2);
        assert!(runner.list_leases().await.unwrap().is_empty());
        let events = runner.log(&id).await;
        assert_includes(
            &of_type(&events, "human.answered"),
            json!([{ "payload": { "actor": { "principalId": "alice" }, "answer": "yes" } }]),
        );
        assert!(of_type(&events, "run.cancelled").is_empty());
        let started = json!({ "payload": { "actor": { "principalId": f.actor.principal_id } } });
        assert_includes(&events[0], started);
    });
}

#[test]
fn refuses_a_missing_protected_origin_rather_than_trusting_its_public_actor() {
    local(async {
        let f = fixture(alice()).await;
        let id = f.root().await;
        let lost = |_, _| async { Err(OrreryError::plain("protected payload unavailable")) };
        f.stores.execution.get_payloads.always(lost);
        let error = f.runtime.prepare_execution(&id).await.unwrap_err();
        assert!(
            error.message().contains("protected payload unavailable"),
            "{}",
            error.message()
        );
        assert!(f.signal(&id).aborted());
    });
}

#[test]
fn releases_binding_and_the_held_lease_when_preparation_fails_without_starting_or_cancelling_work() {
    local(async {
        let f = fixture(alice()).await;
        let id = f.root().await;
        let before = f.orchestrator.log(&id).await;
        let live = Attachments::of(&f.runtime);
        live.prepare.always(|_, prepare| async move {
            prepare.await?;
            Err(OrreryError::plain("preparation interrupted"))
        });
        let runner = f.runner(live.clone());
        let error = runner.run(&id).await.unwrap_err();
        assert!(error.message().contains("preparation interrupted"));
        assert_eq!(live.prepare.calls(), std::slice::from_ref(&id));
        assert_eq!(*live.released.borrow(), std::slice::from_ref(&id));
        assert!(f.signal(&id).aborted());
        assert!(runner.list_leases().await.unwrap().is_empty());
        assert_eq!(runner.log(&id).await, before);
    });
}

#[test]
fn refuses_protected_origin_reference_loss_even_with_the_creation_marker_retained() {
    for retained in [true, false] {
        local(async {
            let f = fixture(alice()).await;
            let id = f.root().await;
            substitute(&f, move |event| {
                event.execution_payload_ref = None;
                created(event).execution_inputs_stored = retained;
            });
            f.refused(&id).await;
        });
    }
}

#[test]
fn does_not_follow_unverified_parent_metadata_or_bind_an_unsealed_public_actor() {
    local(async {
        let f = fixture(alice()).await;
        let legacy = f.orchestrator.start("visible", None).await.unwrap();
        let actor = f.actor.clone();
        substitute(&f, move |event| {
            let created = created(event);
            created.actor = Some(actor.clone());
            created.parent_run_id = Some("public-only-parent".to_owned());
        });
        f.runtime.prepare_execution(&legacy).await.unwrap();
        assert!(f.signal(&legacy).aborted());
    });
}

#[test]
fn requires_authenticated_material_at_an_intermediate_parent_hop() {
    local(async {
        let f = fixture(alice()).await;
        let root = f.root().await;
        let child = f.child(&root, None, None).await;
        let grandchild = f.child(&child, None, None).await;
        substitute(&f, move |event| {
            if event.run_id == child {
                event.execution_payload_ref = None;
            }
        });
        f.refused(&grandchild).await;
    });
}

fn admission_policy(f: &Fixture, run_id: &str, request: bool) -> AdmissionExecutionPolicy {
    let mut policy = json!({
        "schemaVersion": 1,
        "mode": "bounded-first-attachment",
        "generationDigest": "generation-digest",
        "binding": {
            "kind": if request { "request" } else { "direct" },
            "admissionId": "admission",
            "runId": run_id,
            "workspaceId": "workspace",
            "actor": f.actor,
            "generationId": "generation",
            "workflow": { "id": "visible", "version": "1", "revision": "revision" },
        },
        "creation": {
            "eventId": "event",
            "eventSeq": 0,
            "executionPayloadRef": "payload",
            "eventDigest": "event-digest",
            "payloadDigest": "payload-digest",
        },
    });
    if request {
        policy["binding"]["requestId"] = json!("request");
    }
    orrery_js::json::from_value(policy).unwrap()
}

#[test]
fn first_admission_attachment_uses_the_bound_actor_with_launch_grants_without_revision_only_grants() {
    local(async {
        let credential = IssueOptions {
            permissions: Some(vec![Permission::RunsStart]),
            ..alice()
        };
        let f = fixture(credential).await;
        let id = f.root().await;
        let policy = admission_policy(&f, &id, false);
        assert_eq!(code(f.runtime.authorize(&policy).await), "RUN_STATE");
        f.runtime.prepare_execution(&id).await.unwrap();
        f.runtime.authorize(&policy).await.unwrap();
        assert_eq!(code(f.runtime.authorize_execution(&id).await), "RUN_STATE");
        let mut wrong_actor = policy.clone();
        wrong_actor.binding.actor.credential_id = Some("other".to_owned());
        assert_eq!(code(f.runtime.authorize(&wrong_actor).await), "RUN_STATE");
        let mut wrong_workspace = policy;
        wrong_workspace.binding.workspace_id = "other".to_owned();
        assert_eq!(code(f.runtime.authorize(&wrong_workspace).await), "RUN_STATE");
    });
}

#[test]
fn first_request_attachment_requires_plan_write_but_does_not_require_inputs_answer() {
    local(async {
        let permissions = [Permission::RunsStart, Permission::PlanWrite];
        let f = fixture(granted("alice", &permissions, scope("*", RunScope::All))).await;
        let id = f.request_run().await;
        f.runtime.prepare_execution(&id).await.unwrap();
        let policy = admission_policy(&f, &id, true);
        f.runtime.authorize(&policy).await.unwrap();
        let narrowed = json!({ "permissions": ["runs.start"] });
        f.people.amend(&f.original.credential.id, narrowed);
        assert_eq!(code(f.runtime.authorize(&policy).await), "RUN_STATE");
    });
}

#[test]
fn first_attachment_rechecks_revocation_after_durable_ownership_verification() {
    local(async {
        let credential = IssueOptions {
            permissions: Some(vec![Permission::RunsStart]),
            ..alice()
        };
        let f = fixture(credential).await;
        let id = f.root().await;
        f.runtime.prepare_execution(&id).await.unwrap();
        let (runtime, policy) = (f.runtime.clone(), admission_policy(&f, &id, false));
        // Another writer holds the ownership file, so the verification waits for it.
        let lock = f.people.dir.join("ownership.json.lock");
        std::fs::write(&lock, "").unwrap();
        let authorizing = Promise::spawn(async move { runtime.authorize(&policy).await });
        orrery_testkit::settle().await;
        assert!(!authorizing.is_settled());
        f.people.revoke(&f.original).await;
        std::fs::remove_file(&lock).unwrap();
        let refused = authorizing.await.unwrap_err();
        assert!(refused.is(ErrorCode::RunState), "{refused:?}");
        assert!(refused.message().contains("resume explicitly"), "{}", refused.message());
    });
}

/// The run's own credential is revoked, and its principal has these new ones.
async fn revoked<const N: usize>(f: &Fixture) -> [Issued; N] {
    f.people.revoke(&f.original).await;
    let mut issued = Vec::new();
    for _ in 0..N {
        issued.push(f.people.issue(alice()).await);
    }
    issued.try_into().unwrap()
}

/// Takes the run up with this authority. What it executes ends with `result`.
async fn taken_up(f: &Fixture, run_id: &str, by: &Rc<Resumer>, result: Result<RunState>) -> Result<RunState> {
    let operation = Box::new(|| Box::pin(async { result }) as _);
    f.runtime
        .with_resume_authority(run_id, Some(by.clone()), operation)
        .await
}

#[test]
fn refuses_an_authority_that_another_attachment_overtook_while_it_was_asked() {
    local(async {
        let f = fixture(alice()).await;
        let id = f.root().await;
        let [current] = revoked(&f).await;
        let (asked, answer) = (Latch::new(), Latch::new());
        let late = Resumer::new(actor_of(&current));
        let (reached, go) = (asked.clone(), answer.clone());
        late.authorize.always(move |_, _| {
            let (reached, go) = (reached.clone(), go.clone());
            async move {
                reached.release();
                go.wait().await;
                Ok(())
            }
        });
        let (runtime, run) = (f.runtime.clone(), id.clone());
        let checking = Promise::spawn(async move { runtime.check_resume_authority(&run, Some(late)).await });
        asked.wait().await;
        let paused = f.orchestrator.get_state(&id).await.unwrap();
        let (runtime, run) = (f.runtime.clone(), id.clone());
        let overtaken = async || {
            answer.release();
            assert_eq!(code(checking.clone().await), "RUN_LEASED");
            Ok(paused)
        };
        let operation = Box::new(|| Box::pin(overtaken()) as _);
        let first = Resumer::new(actor_of(&current));
        runtime
            .with_resume_authority(&run, Some(first), operation)
            .await
            .unwrap();
    });
}

#[test]
fn a_failed_attachment_gives_the_earlier_renewal_back() {
    local(async {
        let f = fixture(alice()).await;
        let id = f.root().await;
        let [first, second] = revoked(&f).await;
        let (earlier, later) = (Resumer::new(actor_of(&first)), Resumer::new(actor_of(&second)));
        let paused = f.orchestrator.get_state(&id).await.unwrap();
        taken_up(&f, &id, &earlier, Ok(paused)).await.unwrap();
        f.runtime.prepare_execution(&id).await.unwrap();
        f.runtime.release_execution(&id);
        // The second takes over only while the first may not start runs.
        let grants = |permissions: &[&str]| {
            f.people
                .amend(&first.credential.id, json!({ "permissions": permissions }))
        };
        grants(&["runs.read"]);
        let failed = taken_up(&f, &id, &later, Err(OrreryError::plain("interrupted"))).await;
        assert_eq!(failed.unwrap_err().message(), "interrupted");
        assert_eq!(later.authorize.count(), 1);
        f.refused(&id).await;
        grants(&["runs.start", "runs.read", "runs.control", "inputs.answer"]);
        let asked = earlier.authorize.count();
        f.runtime.prepare_execution(&id).await.unwrap();
        assert_eq!((earlier.authorize.count(), later.authorize.count()), (asked + 1, 1));
        assert!(!f.signal(&id).aborted());
    });
}

#[test]
fn a_renewed_authority_that_fails_to_answer_is_told_apart_from_one_that_was_revoked_meanwhile() {
    for revoked_meanwhile in [false, true] {
        local(async {
            let f = fixture(alice()).await;
            let id = f.root().await;
            let [current] = revoked(&f).await;
            let authority = Resumer::new(actor_of(&current));
            let paused = f.orchestrator.get_state(&id).await.unwrap();
            taken_up(&f, &id, &authority, Ok(paused)).await.unwrap();
            let credentials = f.people.credentials.clone();
            authority.authorize.always(move |_, _| {
                let (credentials, id) = (credentials.clone(), current.credential.id.clone());
                async move {
                    if revoked_meanwhile {
                        assert!(credentials.revoke(&id).await?);
                    }
                    Err(OrreryError::plain("the authority is unavailable"))
                }
            });
            let refused = f.runtime.prepare_execution(&id).await.unwrap_err();
            assert!(f.signal(&id).aborted());
            if revoked_meanwhile {
                assert!(refused.is(ErrorCode::RunState));
                assert_includes(&refused.details(), json!({ "executionResumeRequired": true }));
            } else {
                assert_eq!(refused.message(), "the authority is unavailable");
            }
        });
    }
}

#[test]
fn the_creation_marker_alone_refuses_a_run_without_its_protected_origin() {
    local(async {
        let f = fixture(alice()).await;
        let legacy = f.orchestrator.start("visible", None).await.unwrap();
        assert!(f.stores.stores.execution.get_inputs(&legacy).await.unwrap().is_none());
        f.runtime.prepare_execution(&legacy).await.unwrap();
        substitute(&f, |event| created(event).execution_inputs_stored = true);
        f.refused(&legacy).await;
    });
}

#[test]
fn first_attachment_refuses_a_policy_of_the_other_kind_of_admission() {
    local(async {
        let permissions = [Permission::RunsStart, Permission::PlanWrite];
        let f = fixture(granted("alice", &permissions, scope("*", RunScope::All))).await;
        for (id, request) in [(f.root().await, false), (f.request_run().await, true)] {
            f.runtime.prepare_execution(&id).await.unwrap();
            f.runtime.authorize(&admission_policy(&f, &id, request)).await.unwrap();
            let other = f.runtime.authorize(&admission_policy(&f, &id, !request)).await;
            assert_eq!(code(other), "RUN_STATE", "admitted as a Request: {request}");
        }
    });
}

#[test]
fn runs_an_original_launch_without_runs_control_which_only_a_renewed_authority_needs() {
    local(async {
        let permissions = [Permission::RunsStart, Permission::RunsRead, Permission::InputsAnswer];
        let f = fixture(granted("alice", &permissions, scope("visible", RunScope::Owned))).await;
        let id = f.root().await;
        f.runtime.prepare_execution(&id).await.unwrap();
        assert!(!f.signal(&id).aborted());
        let pending = live_ask(&f, &id, "permission");
        assert_eq!(f.runtime.port().inspect(&pending.target), LiveInputState::Pending);
    });
}
