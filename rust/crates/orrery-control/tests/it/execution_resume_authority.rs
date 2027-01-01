//! From packages/daemon/test/execution-resume-authority.test.ts: rotation can authorize a new
//! interpreter, never revive an old tool callback. The methods are called as the daemon dispatches
//! them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_auth::credentials::IssueOptions;
use orrery_auth::errors::{auth_forbidden, run_not_found};
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{Json, OrreryError, Promise, Result, json};
use orrery_contracts::acp::PermissionOptionKind;
use orrery_control::control::{AnswerCall, ControlModel};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::principals::LivePrincipal;
use orrery_control::request_submission::PrincipalSubmissionAuthority;
use orrery_model::submission::{SubmissionResult, SubmissionService};
use orrery_model::*;
use orrery_protocol::{
    DisplayStatus, InputsAnswerParams, InputsAnswerResult, InputsListParams, LiveInputViewState, OpenInputView,
    RunsResumeParams, RunsResumeResult,
};
use orrery_reads::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::live_input::{
    ExecutionResumeAuthority, LiveDecisionIdentity, LiveDecisionTarget, LiveExecution, LiveInputState,
};
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl, ReviewOptions, StartRunOptions};
use orrery_store::{Stores, file_stores, memory_stores};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::agent::Agent;
use crate::support::continuations::directory;
use crate::support::launches::{claims, generate};
use crate::support::operator::{Desk, Installed, authorizer, live};
use crate::support::people::{People, Responder, Resumer, actor, actor_of, granted, preset, scope};
use crate::support::runs::{Runs, of_type, options, workflow};
use crate::support::runtime::{control, runtime_checking};
use crate::support::seam::Latch;
use crate::support::stores::Watched;
use crate::support::submissions::Submissions;
use crate::support::{code, refusal};

const PRIVATE_CHILD: &str = "
id: private-child
name: Child
start: s
nodes:
  s: {type: start}
  gate: {type: gate, question: Child?, options: [go]}
  end: {type: end}
edges: [{from: s, to: gate}, {from: gate, to: end}]
";

#[derive(Clone, Copy, Default)]
struct Setup {
    disk: bool,
    second_gate: bool,
    initial_agent: bool,
    request: bool,
    remembered_only: bool,
    revalidate_ms: Option<f64>,
}

fn visible(setup: Setup) -> WorkflowDefinition {
    let first = if setup.initial_agent { "oldWork" } else { "gate" };
    let last = if setup.second_gate { "again" } else { "end" };
    let mut nodes = String::new();
    let mut edges = String::new();
    if setup.initial_agent {
        nodes += "  oldWork: {type: agent, agent: worker, prompt: Old turn}\n";
        edges += "  - {from: oldWork, to: gate}\n";
    }
    if setup.second_gate {
        nodes += "  again: {type: gate, question: Continue again?, options: [go]}\n";
        nodes += "  more: {type: agent, agent: worker, prompt: Another turn}\n";
        edges += "  - {from: again, to: more}\n  - {from: more, to: end}\n";
    }
    workflow(&format!(
        "
id: visible
name: Visible
start: s
nodes:
  s: {{type: start}}
  gate: {{type: gate, question: Continue?, options: [go]}}
  work: {{type: agent, agent: worker, prompt: Fresh turn}}
  end: {{type: end}}
{nodes}edges:
  - {{from: s, to: {first}}}
  - {{from: gate, to: work}}
  - {{from: work, to: {last}}}
{edges}"
    ))
}

/// One start of the daemon.
struct Boot {
    people: People,
    orchestrator: Rc<Runs>,
    runtime: Rc<DaemonExecutionRuntime>,
    reads: Rc<ReadModel>,
    control: ControlModel,
}

impl Drop for Boot {
    fn drop(&mut self) {
        self.runtime.close();
    }
}

impl Boot {
    fn new(instance: &str, stores: Stores, people: People, agent: &Rc<Agent>, setup: Setup) -> Self {
        let mut options = options(stores, [visible(setup), workflow(PRIVATE_CHILD)]);
        options.session_factory = agent.clone();
        options.human_input = Some(Rc::new(PausingHumanInput));
        let orchestrator = Runs::new(options);
        let every = setup.revalidate_ms.unwrap_or(60_000.0);
        let runtime = runtime_checking(every, "workspace", instance, orchestrator.clone(), &people);
        orchestrator.engine.live_input.set(Some(runtime.clone()));
        orchestrator.engine.admission_execution.set(Some(runtime.clone()));
        Boot {
            reads: Rc::new(ReadModel::new(orchestrator.clone(), None)),
            control: control(orchestrator.clone()),
            people,
            orchestrator,
            runtime,
        }
    }

    /// The live question that waits for a person, once there is one.
    async fn permission(&self, run_id: &str) -> OpenInputView {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let params = InputsListParams {
                run_id: Some(run_id.to_owned()),
                ..InputsListParams::default()
            };
            let page = self.reads.inputs_list(&params, None).await.unwrap();
            let pending = |input: &OpenInputView| {
                let live = input.live.as_ref();
                live.is_some_and(|live| live.state == LiveInputViewState::Pending)
            };
            if let Some(input) = page.inputs.into_iter().find(pending) {
                return input;
            }
            assert!(Instant::now() < deadline, "no live question was asked");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// The gate that waits for a person.
    async fn gate(&self, run_id: &str) -> HumanInputRequest {
        let waiting = self.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        let mut gates = waiting
            .into_iter()
            .filter(|input| input.kind == HumanInputRequestKind::Decision);
        gates.next().expect("an open gate")
    }
}

fn target(input: &OpenInputView) -> orrery_protocol::LiveDecisionTarget {
    input.live.as_ref().unwrap().target.clone()
}

fn inspect(boot: &Boot, input: &OpenInputView) -> LiveInputState {
    let target = target(input);
    let identity = LiveDecisionIdentity {
        instance_id: target.instance_id,
        session_id: target.session_id,
        turn_id: target.turn_id,
        invocation_id: target.invocation_id,
    };
    boot.runtime.port().inspect(&LiveDecisionTarget {
        identity,
        run_id: target.run_id,
        step_run_id: target.step_run_id,
        request_id: target.request_id,
    })
}

struct Fixture {
    first: Boot,
    second: Boot,
    stores: Watched,
    run: String,
    /// What the first boot's run waits for, unless it stopped with an agent's question open.
    gate: Option<HumanInputRequest>,
    old_input: Option<OpenInputView>,
    actor: MutationActor,
    current: MutationActor,
    token: String,
    original_token: String,
    answers: Rc<RefCell<Vec<Option<String>>>>,
    agent: Rc<Agent>,
    grants: IssueOptions,
    _dir: TempWorkspace,
}

async fn fixture(setup: Setup) -> Fixture {
    let dir = TempWorkspace::new();
    let people = People::new();
    let mut permissions = vec![
        Permission::RunsRead,
        Permission::RunsStart,
        Permission::RunsControl,
        Permission::InputsAnswer,
    ];
    let mut allowed = scope("visible", RunScope::Owned);
    if setup.request {
        permissions.push(Permission::PlanWrite);
        allowed = scope("*", RunScope::All);
    }
    let grants = granted("alice", &permissions, allowed);
    let token_file = people.dir.join("token");
    let original = people.credentials.bootstrap(grants.clone(), &token_file).await.unwrap();
    let original_token = people.dir.read("token").trim().to_owned();
    let actor = actor("alice", &original);

    let answers: Rc<RefCell<Vec<Option<String>>>> = Rc::default();
    let given = answers.clone();
    let agent = Agent::new(move |turn| {
        let given = given.clone();
        async move {
            let kind = if setup.remembered_only {
                PermissionOptionKind::AllowAlways
            } else {
                PermissionOptionKind::AllowOnce
            };
            let answer = turn.permission("allow", kind).await?;
            given.borrow_mut().push(answer);
            Ok(())
        }
    });
    let memory = memory_stores(None);
    let open = || match setup.disk {
        true => Watched::over(file_stores(&directory(&dir), None, None).unwrap()),
        false => Watched::over(memory.clone()),
    };
    let first = Boot::new("boot-a", open().stores, people, &agent, setup);
    let run = if setup.request {
        submitted(&first, &original, &actor).await
    } else {
        let run = first.orchestrator.start("visible", Some(actor.clone())).await.unwrap();
        first.people.own(&run, "alice").await;
        run
    };
    let initial = {
        let (orchestrator, run) = (first.orchestrator.clone(), run.clone());
        Promise::spawn(async move { orchestrator.run(&run).await })
    };
    let old_input = match setup.initial_agent {
        true => Some(first.permission(&run).await),
        false => None,
    };
    let gate = if old_input.is_some() {
        // The daemon stops with the question open: the turn is left where it stood (#2597).
        first.runtime.close();
        assert_eq!(code(initial.await), "RUN_STATE");
        None
    } else {
        assert_eq!(initial.await.unwrap().run.status, RunStatus::Paused);
        Some(first.gate(&run).await)
    };
    first.runtime.close();

    let people = first.people.again();
    let rotated = people.credentials.bootstrap(grants.clone(), &token_file).await.unwrap();
    let token = people.dir.read("token").trim().to_owned();
    let stores = open();
    let second = Boot::new("boot-b", stores.stores.clone(), people, &agent, setup);
    if setup.request {
        generate(&second.orchestrator, configuration()).await;
    }
    Fixture {
        first,
        second,
        stores,
        run,
        gate,
        old_input,
        current: crate::support::people::actor("alice", &rotated),
        actor,
        token,
        original_token,
        answers,
        agent,
        grants,
        _dir: dir,
    }
}

fn configuration() -> Json {
    json!({
        "agents": [{ "id": "worker", "command": "unused", "permissions": { "default": "ask" } }],
        "program": { "workflow": "visible", "itemWorkflow": "private-child" },
    })
}

/// A Request that alice submitted, as the run it was admitted as.
async fn submitted(boot: &Boot, credential_id: &str, actor: &MutationActor) -> String {
    let orchestrator = &boot.orchestrator;
    let generations = generate(orchestrator, configuration()).await;
    let claims = claims(&boot.people.dir, orchestrator.stores().execution.clone());
    let submissions = Submissions::new(orchestrator.stores(), generations, claims);
    let principal: LivePrincipal = live(&boot.people.credentials, credential_id);
    let authority = Rc::new(PrincipalSubmissionAuthority {
        workspace_id: "workspace".to_owned(),
        actor: actor.clone(),
        authorizer: authorizer(orchestrator.clone(), &boot.people),
        principal,
    });
    let command = json!({ "title": "Task", "body": "", "workflowId": "visible" });
    let command = orrery_js::json::from_value(command).unwrap();
    match submissions.submit(command, authority, None).await.unwrap() {
        SubmissionResult::Accepted { run_id, .. } => run_id,
        refused => panic!("{refused:?}"),
    }
}

type Resumed = Promise<Result<RunsResumeResult>>;

impl Fixture {
    fn resuming(&self, run_id: &str, authority: Option<&Rc<Resumer>>) -> Resumed {
        self.resuming_as(run_id, authority.map(|authority| authority.clone() as _))
    }

    fn resuming_as(&self, run_id: &str, authority: Option<Rc<dyn ExecutionResumeAuthority>>) -> Resumed {
        let (control, params) = (
            self.second.control.clone(),
            RunsResumeParams {
                run_id: run_id.to_owned(),
            },
        );
        Promise::spawn(async move { control.resume_run(params, authority).await })
    }

    fn answering(&self, request_id: &str, resume: bool) -> Promise<Result<InputsAnswerResult>> {
        self.answering_as(&self.current, request_id, resume)
    }

    fn answering_as(
        &self,
        actor: &MutationActor,
        request_id: &str,
        resume: bool,
    ) -> Promise<Result<InputsAnswerResult>> {
        let params = InputsAnswerParams {
            run_id: Some(self.run.clone()),
            resume,
            ..InputsAnswerParams::new(request_id.to_owned(), "go".to_owned())
        };
        let call = AnswerCall {
            actor: Some(actor.clone()),
            ..AnswerCall::default()
        };
        let control = self.second.control.clone();
        Promise::spawn(async move { control.answer_input(params, call).await })
    }

    fn gate(&self) -> &HumanInputRequest {
        self.gate.as_ref().expect("a gate that waits")
    }

    async fn record_gate(&self) {
        self.answering(&self.gate().id, false).await.unwrap();
    }

    async fn answer(&self, input: &OpenInputView, actor: &MutationActor) -> Result<InputsAnswerResult> {
        let params = InputsAnswerParams {
            run_id: Some(self.run.clone()),
            live: Some(target(input)),
            ..InputsAnswerParams::new(input.id.clone(), "allow".to_owned())
        };
        let call = AnswerCall {
            actor: Some(actor.clone()),
            authority: Some(Responder::new(actor.clone())),
            expected: None,
        };
        self.second.control.answer_input(params, call).await
    }

    async fn permission(&self) -> OpenInputView {
        self.second.permission(&self.run).await
    }

    fn sessions(&self) -> usize {
        self.agent.sessions.borrow().len()
    }

    async fn log(&self) -> Vec<OrreryEvent> {
        self.second.orchestrator.log(&self.run).await
    }

    async fn status(&self) -> RunStatus {
        self.second.orchestrator.get_state(&self.run).await.unwrap().run.status
    }

    async fn unleased(&self) {
        let held = self.second.orchestrator.list_leases().await.unwrap();
        assert!(
            held.is_empty(),
            "{:?}",
            held.iter().map(|held| &held.run_id).collect::<Vec<_>>()
        );
    }

    /// A credential with these grants takes the run up, and its owner answers what it asks.
    async fn retried(&self) {
        let replacement = self.second.people.issue(self.grants.clone()).await;
        let replacement = actor_of(&replacement);
        let retried = self.resuming(&self.run, Some(&Resumer::new(replacement.clone())));
        self.answer(&self.permission().await, &replacement).await.unwrap();
        assert_eq!(retried.await.unwrap().run.status, DisplayStatus::Succeeded);
        assert_eq!(*self.answers.borrow(), [Some("allow".to_owned())]);
    }
}

#[track_caller]
fn assert_resume_required<T: std::fmt::Debug>(result: Result<T>) {
    let refused = refusal(result);
    assert_eq!(refused.code, "RUN_STATE");
    assert_includes(&refused.details, json!({ "executionResumeRequired": true }));
}

#[test]
fn requires_explicit_rotation_attachment_after_a_reconstructed_runtime() {
    local(async {
        for disk in [false, true] {
            let setup = Setup {
                disk,
                second_gate: true,
                ..Setup::default()
            };
            let f = fixture(setup).await;
            let credential = |actor: &MutationActor| actor.credential_id.clone().unwrap();
            let credentials = &f.second.people.credentials;
            assert!(credentials.current(&credential(&f.actor)).is_err());
            assert!(credentials.current(&credential(&f.current)).is_ok());
            let refused = refusal(f.answering(&f.gate().id, true).await);
            assert_eq!(refused.code, "RUN_STATE");
            assert_includes(
                &refused.details,
                json!({ "answerRecorded": true, "executionResumeRequired": true }),
            );
            assert_eq!(f.sessions(), 0);
            assert_eq!(f.status().await, RunStatus::Paused);
            assert_includes(
                &of_type(&f.log().await, "human.answered"),
                json!([{ "payload": { "actor": { "principalId": "alice" }, "answer": "go" } }]),
            );
            let authority = Resumer::new(f.current.clone());
            let resumed = f.resuming(&f.run, Some(&authority));
            let fresh = f.permission().await;
            assert_eq!(target(&fresh).instance_id, "boot-b");
            assert_eq!(f.sessions(), 1);
            assert!(f.answers.borrow().is_empty());
            f.answer(&fresh, &f.current).await.unwrap();
            assert_eq!(resumed.await.unwrap().run.status, DisplayStatus::Waiting);
            assert_eq!(authority.authorize.count(), 2);
            let again = f.second.gate(&f.run).await;
            let continued = f.answering(&again.id, true);
            let next = f.permission().await;
            assert_ne!(target(&next).session_id, target(&fresh).session_id);
            assert_eq!(code(f.answer(&fresh, &f.current).await), "RUN_STATE");
            f.answer(&next, &f.current).await.unwrap();
            continued.await.unwrap();
            assert_eq!(f.status().await, RunStatus::Completed);
            assert_eq!(
                *f.answers.borrow(),
                [Some("allow".to_owned()), Some("allow".to_owned())]
            );
            assert_eq!(authority.authorize.count(), 3);
            f.unleased().await;
            let events = f.log().await;
            assert_includes(
                &events[0],
                json!({ "payload": { "actor": { "principalId": f.actor.principal_id } } }),
            );
            assert!(of_type(&events, "run.cancelled").is_empty());
            let log = orrery_js::json::stringify(&events);
            for secret in [f.original_token.as_str(), f.token.as_str(), "orca1."] {
                assert!(!log.contains(secret));
            }
        }
    });
}

#[test]
fn never_revives_a_real_old_boot_permission_callback_when_attaching_a_fresh_interpreter() {
    local(async {
        let setup = Setup {
            disk: true,
            initial_agent: true,
            ..Setup::default()
        };
        let f = fixture(setup).await;
        assert_eq!(*f.answers.borrow(), []);
        let old = f.old_input.as_ref().unwrap();
        assert_eq!(inspect(&f.first, old), LiveInputState::Expired);
        let orchestrator = &f.second.orchestrator;
        // Its process would be gone; here it is this one, so its lease is broken by hand.
        orchestrator.break_lease(&f.run, true, true).await.unwrap();
        // The turn may have acted, so the step is attempted again only after a review (#357).
        let unreviewed = f.resuming(&f.run, Some(&Resumer::new(f.current.clone()))).await;
        assert!(unreviewed.unwrap_err().message().contains("review"));
        let state = orchestrator.get_state(&f.run).await.unwrap();
        let interrupted = state.step_order.last().unwrap();
        let again = EffectReviewDecision::RunAgain;
        orchestrator
            .review_effect(&f.run, interrupted, again, ReviewOptions::default())
            .await
            .unwrap();
        let resumed = f.resuming(&f.run, Some(&Resumer::new(f.current.clone())));
        let fresh = f.permission().await;
        assert_ne!(target(&fresh).session_id, target(old).session_id);
        assert_eq!(code(f.answer(old, &f.current).await), "RUN_STATE");
        assert_eq!(inspect(&f.second, &fresh), LiveInputState::Pending);
        f.answer(&fresh, &f.current).await.unwrap();
        assert_eq!(resumed.await.unwrap().run.status, DisplayStatus::Waiting);
        assert_eq!(*f.answers.borrow(), [Some("allow".to_owned())]);
        let answered = of_type(&f.log().await, "human.answered");
        assert!(
            answered
                .iter()
                .all(|event| event["payload"]["requestId"] != json!(old.id))
        );
    });
}

#[test]
fn rejects_explicit_attachment_with_lesser_authority() {
    local(async {
        let only = |permissions: &'static [Permission]| {
            move |options: &mut IssueOptions| options.permissions = Some(permissions.to_vec())
        };
        let changes: [Box<dyn Fn(&mut IssueOptions)>; 4] = [
            Box::new(|options| options.principal = "bob".to_owned()),
            Box::new(only(&[Permission::RunsRead, Permission::RunsControl])),
            Box::new(only(&[Permission::RunsRead, Permission::RunsStart])),
            Box::new(|options| options.scope = Some(scope("other", RunScope::Owned))),
        ];
        for change in changes {
            let f = fixture(Setup::default()).await;
            f.record_gate().await;
            let mut lesser = f.grants.clone();
            change(&mut lesser);
            let issued = f.second.people.issue(lesser).await;
            let before = f.log().await;
            let authority = Resumer::new(actor_of(&issued));
            assert_resume_required(f.resuming(&f.run, Some(&authority)).await);
            assert_eq!(f.sessions(), 0);
            assert_eq!(f.log().await, before);
            f.unleased().await;
            assert_resume_required(f.resuming(&f.run, None).await);
            f.retried().await;
        }
    });
}

#[test]
fn requires_plan_write_again_for_a_sealed_request_admitted_origin() {
    local(async {
        let setup = Setup {
            request: true,
            ..Setup::default()
        };
        let f = fixture(setup).await;
        f.record_gate().await;
        let lesser = IssueOptions {
            permissions: Some(vec![
                Permission::RunsRead,
                Permission::RunsStart,
                Permission::RunsControl,
            ]),
            ..f.grants.clone()
        };
        let issued = f.second.people.issue(lesser).await;
        let authority = Resumer::new(actor_of(&issued));
        assert_resume_required(f.resuming(&f.run, Some(&authority)).await);
        assert_eq!(f.sessions(), 0);
    });
}

#[test]
fn rechecks_revocation_after_an_await_and_discards_failed_attachment() {
    local(async {
        for barrier in ["authorization", "owner lease"] {
            let f = fixture(Setup::default()).await;
            f.record_gate().await;
            let (entered, release) = (Latch::new(), Latch::new());
            let authority = Resumer::new(f.current.clone());
            let (reached, go) = (entered.clone(), release.clone());
            if barrier == "authorization" {
                authority.authorize.always(move |_, _| {
                    let (reached, go) = (reached.clone(), go.clone());
                    async move {
                        reached.release();
                        go.wait().await;
                        Ok(())
                    }
                });
            } else {
                f.stores.leases.acquire.once(move |_, acquire| {
                    let (reached, go) = (reached.clone(), go.clone());
                    async move {
                        reached.release();
                        go.wait().await;
                        acquire.await
                    }
                });
            }
            let before = f.log().await;
            let resumed = f.resuming(&f.run, Some(&authority));
            entered.wait().await;
            let current = f.current.credential_id.as_deref().unwrap();
            assert!(f.second.people.credentials.revoke(current).await.unwrap());
            release.release();
            assert_resume_required(resumed.await);
            assert_eq!(f.sessions(), 0);
            assert_eq!(f.log().await, before);
            f.unleased().await;
            assert_resume_required(f.resuming(&f.run, None).await);
            f.retried().await;
        }
    });
}

#[test]
fn refuses_an_authority_handoff_while_an_old_interpreter_is_still_attached() {
    local(async {
        let f = fixture(Setup::default()).await;
        f.record_gate().await;
        let resumed = f.resuming(&f.run, Some(&Resumer::new(f.current.clone())));
        let input = f.permission().await;
        let current = f.current.credential_id.as_deref().unwrap();
        let credentials = &f.second.people.credentials;
        let replacement = credentials.rotate(current, Default::default()).await.unwrap();
        let authority = Resumer::new(actor_of(&replacement));
        assert_eq!(code(f.resuming(&f.run, Some(&authority)).await), "RUN_LEASED_ELSEWHERE");
        assert_eq!(authority.authorize.count(), 0);
        assert_eq!(f.sessions(), 1);
        assert!(f.second.runtime.execution_signal(&f.run).aborted());
        assert_resume_required(resumed.await);
        assert_eq!(*f.answers.borrow(), []);
        assert_eq!(code(f.answer(&input, &f.current).await), "RUN_STATE");
    });
}

#[test]
fn authorizes_sealed_root_lineage_when_explicitly_attaching_a_child() {
    local(async {
        let f = fixture(Setup::default()).await;
        let orchestrator = &f.second.orchestrator;
        let child_of = |parent: &str, step: &str, actor: Option<MutationActor>| StartRunOptions {
            workflow_id: Some("private-child".to_owned()),
            parent_run_id: Some(parent.to_owned()),
            parent_step_run_id: Some(step.to_owned()),
            actor,
            ..StartRunOptions::default()
        };
        let substituted = crate::support::people::actor("substituted", "unknown");
        let child = child_of(&f.run, "spawn", Some(substituted));
        let child = orchestrator.start_run(child, None).await.unwrap();
        let grandchild = child_of(&child, "spawn-again", None);
        let grandchild = orchestrator.start_run(grandchild, None).await.unwrap();
        assert_eq!(f.second.people.ownership.owner(&child).unwrap(), None);
        let authority = Resumer::new(f.current.clone());
        let resumed = f.resuming(&grandchild, Some(&authority)).await.unwrap();
        assert_eq!(resumed.run.status, DisplayStatus::Waiting);
        let asked = authority.authorize.calls();
        assert_eq!(asked.len(), 2);
        let origin = &asked[0];
        assert_eq!(origin.root_id, f.run);
        assert_eq!(origin.workflow_id, "visible");
        assert!(!origin.request);
        assert_eq!(origin.actor, f.actor);
        // Resume the child only here: ancestor continuation is a separate interpreter action.
        let gate = f.second.gate(&grandchild).await;
        let answer = InputsAnswerParams {
            run_id: Some(grandchild.clone()),
            resume: false,
            ..InputsAnswerParams::new(gate.id, "go".to_owned())
        };
        let call = AnswerCall {
            actor: Some(f.current.clone()),
            ..AnswerCall::default()
        };
        f.second.control.answer_input(answer, call).await.unwrap();
        let resumed = f.resuming(&grandchild, None).await.unwrap();
        assert_eq!(resumed.run.status, DisplayStatus::Succeeded);
        assert_eq!(authority.authorize.count(), 3);
        assert_includes(
            &orchestrator.log(&grandchild).await[0],
            json!({ "payload": { "parentRunId": child } }),
        );
    });
}

fn desk(f: &Fixture) -> Rc<Desk> {
    let boot = &f.second;
    Desk::open(
        boot.orchestrator.clone(),
        &boot.control,
        &boot.people,
        Installed::default(),
    )
}

fn calling(desk: &Rc<Desk>, token: &str, method: &'static str, params: Json) -> Promise<Result<Json>> {
    let (desk, token) = (desk.clone(), token.to_owned());
    Promise::spawn(async move { desk.call_with(&token, method, params).await })
}

#[test]
fn runs_guarded_resume_with_current_launch_authority_audits_identity_and_accepts_only_the_fresh_callback() {
    local(async {
        let setup = Setup {
            disk: true,
            ..Setup::default()
        };
        let f = fixture(setup).await;
        let desk = desk(&f);
        let resume = json!({ "runId": f.run });
        let answer = json!({ "runId": f.run, "requestId": f.gate().id, "optionId": "go", "resume": true });
        let refused = refusal(calling(&desk, &f.token, "inputs.answer", answer).await);
        assert_eq!(refused.code, "RUN_STATE");
        assert_includes(
            &refused.details,
            json!({ "answerRecorded": true, "executionResumeRequired": true }),
        );
        assert_eq!(f.sessions(), 0);
        let resuming = |token: &str| calling(&desk, token, "runs.resume", resume.clone());
        assert_eq!(code(resuming(&f.original_token).await), "AUTH_INVALID");
        let issue = |change: IssueOptions| f.second.people.issue(change);
        let only = |permissions: &[Permission]| IssueOptions {
            permissions: Some(permissions.to_vec()),
            ..f.grants.clone()
        };
        let control_only = issue(only(&[Permission::RunsRead, Permission::RunsControl])).await;
        assert_eq!(code(resuming(&control_only.token).await), "AUTH_FORBIDDEN");
        let start_only = issue(only(&[Permission::RunsRead, Permission::RunsStart])).await;
        assert_eq!(code(resuming(&start_only.token).await), "AUTH_FORBIDDEN");
        let elsewhere = IssueOptions {
            scope: Some(scope("other", RunScope::Owned)),
            ..f.grants.clone()
        };
        let out_of_scope = issue(elsewhere).await;
        assert_eq!(code(resuming(&out_of_scope.token).await), "RUN_NOT_FOUND");
        let different = issue(preset("bob", PresetName::Owner)).await;
        assert_resume_required(resuming(&different.token).await);
        assert_eq!(f.sessions(), 0);
        let resumed = resuming(&f.token);
        let input = f.permission().await;
        let answer = json!({
            "runId": f.run, "requestId": input.id, "optionId": "allow", "live": target(&input), "resume": true,
        });
        calling(&desk, &f.token, "inputs.answer", answer).await.unwrap();
        assert_includes(&resumed.await.unwrap(), json!({ "run": { "status": "succeeded" } }));
        assert_eq!(*f.answers.borrow(), [Some("allow".to_owned())]);
        let audit = orrery_js::json::to_value(&*desk.audit.records.borrow());
        let ours = json!({
            "principal": "alice", "kind": "credential", "credential": f.current.credential_id,
        });
        let recorded = audit.as_array().unwrap().iter().any(|record| {
            record["operation"] == "runs.resume" && record["outcome"] == "succeeded" && record["actor"] == ours
        });
        assert!(recorded, "{audit}");
        let log = orrery_js::json::stringify(&json!({ "events": f.log().await, "audit": audit }));
        let tokens = [
            &f.token,
            &f.original_token,
            &control_only.token,
            &start_only.token,
            &out_of_scope.token,
            &different.token,
        ];
        for token in tokens {
            assert!(!log.contains(token.as_str()));
        }
        assert!(!log.contains("orca1."));
    });
}

#[test]
fn keeps_the_recorded_answer_recovery_hint_when_renewed_authority_is_revoked_during_the_next_resume_lease() {
    local(async {
        let setup = Setup {
            second_gate: true,
            ..Setup::default()
        };
        let f = fixture(setup).await;
        let desk = desk(&f);
        f.record_gate().await;
        let resumed = calling(&desk, &f.token, "runs.resume", json!({ "runId": f.run }));
        f.answer(&f.permission().await, &f.current).await.unwrap();
        resumed.await.unwrap();
        let again = f.second.gate(&f.run).await;
        let (entered, release) = (Latch::new(), Latch::new());
        let (reached, go, acquisitions) = (entered.clone(), release.clone(), Rc::new(Cell::new(0)));
        f.stores.leases.acquire.always(move |_, acquire| {
            let (reached, go) = (reached.clone(), go.clone());
            acquisitions.set(acquisitions.get() + 1);
            let second = acquisitions.get() == 2;
            async move {
                if second {
                    reached.release();
                    go.wait().await;
                }
                acquire.await
            }
        });
        let answer = json!({ "runId": f.run, "requestId": again.id, "optionId": "go", "resume": true });
        let answered = calling(&desk, &f.token, "inputs.answer", answer);
        entered.wait().await;
        let current = f.current.credential_id.as_deref().unwrap();
        assert!(f.second.people.credentials.revoke(current).await.unwrap());
        release.release();
        let refused = refusal(answered.await);
        assert_eq!(refused.code, "RUN_STATE");
        assert_includes(
            &refused.details,
            json!({ "answerRecorded": true, "executionResumeRequired": true }),
        );
        assert_eq!(f.sessions(), 1);
        assert_eq!(f.status().await, RunStatus::Paused);
        let recorded = of_type(&f.log().await, "human.answered");
        let recorded = recorded
            .iter()
            .filter(|event| event["payload"]["requestId"] == json!(again.id));
        assert_eq!(recorded.count(), 1);
        f.unleased().await;
    });
}

/// A run whose renewed credential then parks at a second gate.
struct Renewed {
    f: Fixture,
    gate: HumanInputRequest,
}

impl std::ops::Deref for Renewed {
    type Target = Fixture;
    fn deref(&self) -> &Fixture {
        &self.f
    }
}

async fn renewed_at_second_gate(setup: Setup) -> Renewed {
    let f = fixture(Setup {
        disk: true,
        second_gate: true,
        ..setup
    })
    .await;
    f.record_gate().await;
    let resumed = f.resuming_as(&f.run, Some(live_authority(&f, &f.current)));
    f.answer(&f.permission().await, &f.current).await.unwrap();
    assert_eq!(resumed.await.unwrap().run.status, DisplayStatus::Waiting);
    let gate = f.second.gate(&f.run).await;
    Renewed { f, gate }
}

/// The daemon's own resume authority, which reads the credential and the run's visibility again each time.
fn live_authority(f: &Fixture, actor: &MutationActor) -> Rc<dyn ExecutionResumeAuthority> {
    let people = &f.second.people;
    let principal = people.current(actor.credential_id.as_deref().unwrap());
    authorizer(f.second.orchestrator.clone(), people).execution_resume_authority(&principal)
}

impl Renewed {
    /// As an operator's edit of the credentials file: the same credential, still current, granted less.
    fn narrow(&self, changes: Json) {
        let credential = self.current.credential_id.as_deref().unwrap();
        self.second.people.amend(credential, changes);
        assert!(self.second.people.credentials.current(credential).is_ok());
    }

    /// Narrowed by one permission.
    fn without(&self, dropped: &str) -> Json {
        let granted = self.grants.permissions.as_ref().unwrap();
        let kept = granted.iter().map(|permission| permission.as_str());
        json!({ "permissions": kept.filter(|permission| *permission != dropped).collect::<Vec<_>>() })
    }

    async fn go_on(&self, actor: &MutationActor) -> Result<InputsAnswerResult> {
        self.answering_as(actor, &self.gate.id, true).await
    }

    /// What a refusal says when it does not tell what became of the credential.
    fn generic(&self) -> Json {
        json!({
            "executionResumeRequired": true, "runId": self.run, "requestId": self.gate.id, "answerRecorded": true,
        })
    }

    /// The answer is durable once and the run is parked, whatever refused the attachment.
    async fn parked(&self) {
        assert_eq!(self.sessions(), 1);
        assert_eq!(self.status().await, RunStatus::Paused);
        let answered = of_type(&self.log().await, "human.answered");
        let ours = answered
            .iter()
            .filter(|event| event["payload"]["requestId"] == json!(self.gate.id));
        assert_eq!(ours.count(), 1);
        self.unleased().await;
    }
}

const GENERIC: &str = "answer recorded; resume the run explicitly with current launch authority";

#[test]
fn says_what_the_renewed_credential_lost_keeps_the_answer_and_lets_a_full_credential_replace_it() {
    for (lost, request) in [
        ("runs.start", false),
        ("runs.control", false),
        ("the workflow scope", false),
        ("plan.write", true),
    ] {
        local(async {
            let setup = Setup {
                request,
                ..Setup::default()
            };
            let f = renewed_at_second_gate(setup).await;
            f.narrow(match lost {
                "the workflow scope" => json!({ "scope": { "workflows": ["other"], "runs": "owned" } }),
                permission => f.without(permission),
            });
            let refused = refusal(f.go_on(&f.current).await);
            assert_eq!(refused.code, "RUN_STATE", "{lost}");
            assert_eq!(
                refused.message,
                "answer recorded; the credential running this run no longer has the grants it needs, so resume the \
                 run explicitly with one that does"
            );
            let mut details = f.generic();
            details["executionDenied"] = json!("AUTH_FORBIDDEN");
            assert_eq!(json!(refused.details), details);
            f.parked().await;
            // The narrowed credential's own explicit resume meets the denial the detail named.
            let own = f.resuming_as(&f.run, Some(live_authority(&f, &f.current)));
            assert_eq!(code(own.await), "AUTH_FORBIDDEN", "{lost}");
            f.parked().await;
            let replacement = actor_of(&f.second.people.issue(f.grants.clone()).await);
            let resumed = f.resuming_as(&f.run, Some(live_authority(&f, &replacement)));
            f.answer(&f.permission().await, &replacement).await.unwrap();
            assert_eq!(resumed.await.unwrap().run.status, DisplayStatus::Succeeded);
        });
    }
}

#[test]
fn ends_an_attached_renewed_authority_by_poll_at_the_callback_and_at_delivery() {
    for revoked in [false, true] {
        local(async {
            let setup = Setup {
                revalidate_ms: Some(20.0),
                ..Setup::default()
            };
            let f = renewed_at_second_gate(setup).await;
            let answered = f.answering(&f.gate.id, true);
            let input = f.permission().await;
            let runtime = &f.second.runtime;
            let signal = runtime.execution_signal(&f.run);
            assert!(!signal.aborted());
            runtime.authorize_execution(&f.run).await.unwrap();
            if revoked {
                let current = f.current.credential_id.as_deref().unwrap();
                assert!(f.second.people.credentials.revoke(current).await.unwrap());
            } else {
                f.narrow(f.without("runs.control"));
            }
            // Nothing asks about the run here: the background poll alone ends its authority.
            signal.wait().await;
            assert_eq!(code(f.answer(&input, &f.current).await), "RUN_STATE");
            // The run stops where it stands; the second turn's agent is not told "cancelled" (#2597).
            let refused = refusal(answered.await);
            assert_eq!(refused.code, "RUN_STATE");
            assert_includes(
                &refused.details,
                json!({ "answerRecorded": true, "executionResumeRequired": true }),
            );
            assert_eq!(*f.answers.borrow(), [Some("allow".to_owned())]);
            assert_resume_required(runtime.authorize_execution(&f.run).await);
            f.unleased().await;
        });
    }
}

#[test]
fn does_not_call_a_revoked_credential_narrowed_nor_tell_another_principal_which_it_was() {
    local(async {
        let f = renewed_at_second_gate(Setup::default()).await;
        let current = f.current.credential_id.as_deref().unwrap();
        assert!(f.second.people.credentials.revoke(current).await.unwrap());
        let gone = refusal(f.go_on(&f.current).await);
        assert_eq!(gone.message, GENERIC);
        assert_eq!(json!(gone.details), f.generic());
        f.parked().await;

        let f = renewed_at_second_gate(Setup::default()).await;
        f.narrow(json!({ "permissions": ["runs.read"] }));
        let bob = f.second.people.issue(preset("bob", PresetName::Owner)).await;
        let other = refusal(f.go_on(&actor_of(&bob)).await);
        assert_eq!(other.message, GENERIC);
        assert_eq!(json!(other.details), f.generic());
        f.parked().await;
    });
}

#[test]
fn keeps_the_recorded_answer_when_the_run_stops_being_visible_to_the_renewed_credential() {
    local(async {
        let f = renewed_at_second_gate(Setup::default()).await;
        let people = &f.second.people;
        people.ownership.forget(&f.run, "alice").unwrap();
        people.ownership.settle().await;
        people.own(&f.run, "bob").await;
        let refused = refusal(f.go_on(&f.current).await);
        assert_eq!(refused.code, "RUN_STATE");
        assert_eq!(json!(refused.details), f.generic());
        f.parked().await;
    });
}

#[test]
fn never_answers_a_recorded_gate_with_a_bare_refusal_from_the_attachments_last_check() {
    let refusals: [fn(&str) -> OrreryError; 2] = [|_| auth_forbidden(), run_not_found];
    for refuse in refusals {
        local(async {
            let setup = Setup {
                second_gate: true,
                ..Setup::default()
            };
            let f = fixture(setup).await;
            f.record_gate().await;
            let authority = Resumer::new(f.current.clone());
            let resumed = f.resuming(&f.run, Some(&authority));
            f.answer(&f.permission().await, &f.current).await.unwrap();
            resumed.await.unwrap();
            let gate = f.second.gate(&f.run).await;
            let run = f.run.clone();
            authority.authorize.always(move |_, _| {
                let refused = refuse(&run);
                async move { Err(refused) }
            });
            let refused = refusal(f.answering(&gate.id, true).await);
            assert_eq!(refused.code, "RUN_STATE");
            assert_includes(
                &refused.details,
                json!({ "answerRecorded": true, "executionResumeRequired": true, "requestId": gate.id }),
            );
        });
    }
}

#[test]
fn cancels_remembered_only_agent_permission_options_without_publishing_an_unanswerable_live_card() {
    local(async {
        let setup = Setup {
            remembered_only: true,
            ..Setup::default()
        };
        let f = fixture(setup).await;
        f.record_gate().await;
        let authority = Resumer::new(f.current.clone());
        f.resuming(&f.run, Some(&authority)).await.unwrap();
        assert_eq!(f.sessions(), 1);
        assert_eq!(*f.answers.borrow(), [None]);
        let asked = of_type(&f.log().await, "human.requested");
        assert!(asked.iter().all(|event| event["payload"]["kind"] != "permission"));
    });
}
