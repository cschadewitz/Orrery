//! Admission of a run without a Request, from packages/engine/test/admission-retry-direct.test.ts.
//! Creation and the first attachment are support/admission.rs's: that a run here "completes" says
//! that the fence and the workspace check let it go on.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::support::admission::*;
use async_trait::async_trait;
use orrery_admission::admission_execution::read_admission_execution_status;
use orrery_base::{AbortSignal, ErrorCode, Json, Result, json};
use orrery_core::features::only_features;
use orrery_core::hooks::{HookDecisionValue, HookEventName};
use orrery_engine::turn_limit::TurnLimitState;
use orrery_hooks::lifecycle::{GateDecidedBy, GateVerdict, LifecycleGateRunner, RawLifecycleEvent};
use orrery_js::json::{from_value, parse, to_value};
use orrery_model::admission_retry::RetryOptions;
use orrery_model::submission::DirectAdmissionCommand;
use orrery_model::{OrreryEventType, RunOrigin, RunStatus, RunTurnLimit, Workspace};
use orrery_run::orchestrator::StartRunOptions;
use orrery_run::workspace::ProvisionInput;
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

const REF: &str = "refs/heads/feature";
const REFUSED_WORKFLOW: &str = "orca:refused-admission"; // rename-keep: persisted name kept on purpose
const RECEIPTS: &str = ".git/orca-root-workspaces"; // rename-keep: persisted name kept on purpose

async fn fixture() -> World {
    World::new(Setup::default()).await
}

/// Every run gets a worktree of its own, and may name one of these refs.
async fn isolated(allowed_refs: Vec<&'static str>) -> World {
    World::new(Setup {
        allowed_refs: Some(allowed_refs),
        ..Setup::default()
    })
    .await
}

fn crash(at: impl Fn(&Call) -> bool + 'static) -> Hook {
    failing_once(at, "crash")
}

#[track_caller]
fn is_accepted(answer: &Json) {
    assert_includes(
        answer,
        json!({ "state": "resolved", "result": { "state": "accepted" } }),
    );
}

#[track_caller]
fn is_recoverable(answer: &Json, code: &str) {
    let failure = json!({ "state": "recoverable-failure", "failure": { "code": code } });
    assert_includes(answer, json!({ "state": "resolved", "result": failure }));
}

/// The final refusal of a ref that moved.
#[track_caller]
fn is_moved(answer: &Json, why: &str) {
    is_recoverable(answer, "GIT_REF_MOVED");
    let message = text(answer, "/result/failure/message");
    assert!(message.contains(why), "{message}");
}

fn operation_id(answer: &Json) -> &str {
    text(answer, "/operationId")
}

fn run_id(answer: &Json) -> &str {
    text(answer, "/result/runId")
}

#[test]
fn admits_a_direct_run_without_fabricating_a_request_or_driving_execution_and_retries_retain_identity() {
    local(async {
        let f = fixture().await;
        let first = f.admit(&command(), "intent").await.unwrap();
        is_accepted(&first);
        assert_eq!(f.stores().requests.list().await.unwrap(), []);
        let ids = f.runs().await;
        let [id] = ids.as_slice() else { panic!("{ids:?}") };
        assert_eq!(f.state(id).await.status, RunStatus::Created);
        let owner = f.owner.owner_of(id).await.unwrap();
        assert_eq!(owner, Some(json!({ "principalId": "owner" })));
        f.run(id).await.unwrap();
        let events = f.events(id).await.len();
        let explicit = DirectAdmissionCommand {
            vars: Some(Default::default()),
            ..command()
        };
        assert_eq!(f.admit(&explicit, "intent").await.unwrap(), replayed(&first));
        assert_eq!(f.events(id).await.len(), events);
        // Fresh validation and preparation each capture; accepted replay does neither.
        assert_eq!((f.tap.times(&Call::Capture), f.starts()), (2, 1));
    });
}

#[test]
fn records_an_admissions_turn_limit_with_the_run_and_a_replay_must_state_the_same_one() {
    local(async {
        let _on = only_features(&["one-off-workflows", "coordinator"]);
        let f = fixture().await;
        let limited = |max| DirectAdmissionCommand {
            turn_limit: Some(RunTurnLimit { max }),
            ..command()
        };
        let first = f.admit(&limited(7), "limited").await.unwrap();
        is_accepted(&first);
        let ids = f.runs().await;
        let [id] = ids.as_slice() else { panic!("{ids:?}") };
        let recorded = TurnLimitState {
            max: 7,
            allowed: 7,
            used: 0,
            stopped: false,
        };
        assert_eq!(f.orchestrator.turn_limit_state(id).await.unwrap(), Some(recorded));
        assert_eq!(f.admit(&limited(7), "limited").await.unwrap(), replayed(&first));
        assert_eq!(f.admit(&limited(8), "limited").await.unwrap_err().message(), "conflict");
    });
}

// A run on a checkout of its own is for Linux only: `available` of owned_root_worktree.rs.
#[cfg(target_os = "linux")]
#[test]
fn isolated_duplicate_admissions_retain_one_workspace_and_never_repeat_execution_after_acknowledgement_loss() {
    local(async {
        let f = isolated(vec!["refs/heads/*"]).await;
        let untrusted = json!({ "repo": "/untrusted", "workspace": "/untrusted", "branchPrefix": "untrusted/" });
        let command = DirectAdmissionCommand {
            vars: untrusted.as_object().cloned(),
            ..command()
        };
        let first = f.admit(&command, "owned-root").await.unwrap();
        is_accepted(&first);
        let id = run_id(&first);
        assert_eq!(f.runs().await, [id]);
        let workspace = f.state(id).await.workspace;
        assert_eq!(workspace.cwd, f.dir.join(&format!("trees/{id}")).to_str().unwrap());
        assert_eq!(workspace.branch, Some(format!("orrery/roots/{id}")));
        let duplicates = tokio::join!(f.admit(&command, "owned-root"), f.admit(&command, "owned-root"));
        assert_eq!(duplicates.0.unwrap(), replayed(&first));
        assert_eq!(duplicates.1.unwrap(), replayed(&first));
        f.run(id).await.unwrap();
        f.run(id).await.unwrap();
        let events = f.events(id).await;
        let started = events
            .iter()
            .filter(|event| event.event_type() == OrreryEventType::RunStarted);
        assert_eq!(started.count(), 1);
        assert_eq!(f.starts(), 1);
        assert_eq!(f.stores().requests.list().await.unwrap(), []);
        assert_eq!(f.stores().work_items.list().await.unwrap(), []);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn names_a_base_branch_the_repository_does_not_have_and_reserves_nothing_for_the_run() {
    local(async {
        let f = isolated(vec!["refs/heads/*"]).await;
        let repo = f.dir.path().to_str().unwrap();
        git(repo, &["branch", "-m", "main", "trunk"]);
        let refused = f.admit(&command(), "base").await.unwrap_err();
        assert!(refused.is(ErrorCode::ConfigInvalid), "{refused:?}");
        assert!(refused.message().contains("base branch 'main' was not found"));
        assert_eq!(f.starts(), 0);
        assert_eq!(f.runs().await, [""; 0]);
        // Nothing was claimed: the same key starts the run once the branch is there.
        git(repo, &["branch", "-m", "trunk", "main"]);
        is_accepted(&f.admit(&command(), "base").await.unwrap());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn keeps_exact_owned_receipt_and_private_input_guard_after_provisioning_but_before_publication() {
    local(async {
        let f = isolated(vec!["refs/heads/*"]).await;
        let publishes = |call: &Call| *call == Call::Append(OrreryEventType::RunCreated);
        f.tap.before(failing(publishes, "before publication"));
        let first = f.admit(&command(), "failed-root").await.unwrap();
        is_recoverable(&first, "RUN_STATE");
        let id = run_id(&first);
        let receipt = || f.dir.read(&format!("{RECEIPTS}/{id}.json"));
        let before = receipt();
        let repo = path_of(&f.dir);
        let expected = json!({ "runId": id, "repo": repo, "path": format!("{repo}/trees/{id}") });
        assert_includes(&parse(&before).unwrap(), expected);
        assert!(f.stores().execution.get_inputs(id).await.unwrap().is_some());
        let result = f.reconcile(operation_id(&first)).await;
        let kept = json!({ "state": "recoverable-failure", "runId": id });
        assert_includes(&result, json!({ "operationId": operation_id(&first), "result": kept }));
        assert_eq!(receipt(), before);
        assert_eq!(f.starts(), 1);
        assert_eq!(f.runs().await, Vec::<String>::new());
    });
}

#[test]
fn reconciles_original_run_after_ownership_interruption() {
    local(async {
        let f = fixture().await;
        f.tap.before(crash(|call| *call == Call::OnRunAdmitted));
        let first = f.admit(&command(), "intent").await.unwrap();
        is_recoverable(&first, "RUN_STATE");
        is_accepted(&f.reconcile(operation_id(&first)).await);
        assert_eq!((f.starts(), f.tap.times(&Call::RestoreLaunch)), (1, 0));
        assert_eq!(f.runs().await.len(), 1);
    });
}

#[test]
fn does_not_repeat_uncertain_workspace_provisioning_after_private_input_persistence() {
    local(async {
        let f = fixture().await;
        f.tap.after(crash(
            |call| matches!(call, Call::PutInputs { run_id, .. } if run_id.starts_with("run_")),
        ));
        let first = f.admit(&command(), "intent").await.unwrap();
        is_recoverable(&f.reconcile(operation_id(&first)).await, "RUN_STATE");
        assert_eq!(f.starts(), 1);
        assert_eq!(f.runs().await, Vec::<String>::new());
    });
}

/// An admission whose process went away once its run was created.
async fn created_and_crashed(f: &World) -> Json {
    f.tap.after(crash(|call| *call == Call::StartRun));
    let first = f.admit(&command(), "intent").await.unwrap();
    is_recoverable(&first, "RUN_STATE");
    first
}

fn policy_of(run_id: &str) -> String {
    format!("admission-execution-policy:{run_id}")
}

fn is_reservation(id: &str) -> bool {
    id.starts_with("admission-execution-intent:")
}

#[test]
fn finishes_a_policy_publish_interrupted_after_the_root_was_created_from_the_reservation() {
    // #2151
    local(async {
        let f = fixture().await;
        let first = created_and_crashed(&f).await;
        let id = run_id(&first);
        // The root exists with its creation alone and no policy: nothing may attach to it yet.
        assert_eq!(f.stores().events.last_seq(id).await.unwrap(), Some(0));
        let reservation = f.generation_record(&format!("admission-execution-intent:{id}")).await;
        assert!(reservation.is_some());
        let status = read_admission_execution_status(f.stores(), id).await;
        assert_eq!(status.state(), "unknown");
        // Reconciling publishes the policy reserved before the run existed and accepts the same run.
        let reconciled = f.reconcile(operation_id(&first)).await;
        let accepted = json!({ "state": "accepted", "runId": id });
        let expected = json!({ "operationId": operation_id(&first), "state": "resolved", "result": accepted });
        assert_includes(&reconciled, expected);
        assert_eq!(f.admit(&command(), "intent").await.unwrap(), replayed(&reconciled));
        assert_eq!((f.starts(), f.tap.times(&Call::RestoreLaunch)), (1, 0));
        assert_eq!(f.runs().await, [id]);
        assert_eq!(f.run(id).await.unwrap().status, RunStatus::Completed);
    });
}

#[test]
fn keeps_a_root_created_without_a_reservation_unaccepted_and_writes_no_policy_after_the_fact() {
    local(async {
        let f = fixture().await;
        // As a worker from before #2151 admits: it writes no reservation.
        let unreserved = |id: &str, value| (!is_reservation(id)).then_some(value);
        f.tap.write_generation.replace(Some(Rc::new(unreserved)));
        let first = created_and_crashed(&f).await;
        let id = run_id(&first);
        f.tap.restore();
        let reconciled = f.reconcile(operation_id(&first)).await;
        is_recoverable(&reconciled, "RUN_STATE");
        assert_eq!(run_id(&reconciled), id);
        assert_eq!(f.generation_record(&policy_of(id)).await, None);
        let status = read_admission_execution_status(f.stores(), id).await;
        assert_eq!(status.state(), "unknown");
        assert_eq!(f.starts(), 1);
    });
}

#[test]
fn still_accepts_a_root_whose_policy_was_published_without_a_reservation() {
    local(async {
        let f = fixture().await;
        f.tap.before(crash(|call| *call == Call::OnRunAdmitted));
        let first = f.admit(&command(), "intent").await.unwrap();
        is_recoverable(&first, "RUN_STATE");
        // As a worker from before #2151 left it: the policy published, no reservation beside it.
        let unreserved = |id: &str, stored: Option<Json>| stored.filter(|_| !is_reservation(id));
        f.tap.read_generation.replace(Some(Rc::new(unreserved)));
        is_accepted(&f.reconcile(operation_id(&first)).await);
        assert_eq!(f.starts(), 1);
    });
}

#[test]
fn refuses_a_reservation_that_names_another_binding_even_with_the_root_created() {
    local(async {
        let f = fixture().await;
        let elsewhere = |id: &str, mut value: Json| {
            if is_reservation(id) {
                value["binding"]["workspaceId"] = "another-workspace".into();
            }
            Some(value)
        };
        f.tap.write_generation.replace(Some(Rc::new(elsewhere)));
        let first = created_and_crashed(&f).await;
        f.tap.restore();
        is_recoverable(&f.reconcile(operation_id(&first)).await, "RUN_STATE");
        assert_eq!(f.generation_record(&policy_of(run_id(&first))).await, None);
    });
}

fn origin(run_id: &str) -> RunOrigin {
    from_value(json!({
        "workspaceId": "8c1f2d3e-0a4b-4c5d-8e6f-7a8b9c0d1e2f",
        "runId": run_id,
        "stepRunId": "step_01JD0000000000000000000000",
    }))
    .unwrap()
}

fn from(origin: RunOrigin) -> DirectAdmissionCommand {
    DirectAdmissionCommand {
        origin: Some(origin),
        ..command()
    }
}

#[test]
fn records_a_stated_origin_on_the_admitted_run_and_a_key_replayed_with_another_origin_conflicts() {
    // #883
    local(async {
        let f = fixture().await;
        let own = origin("run_01JD0000000000000000000000");
        let first = f.admit(&from(own.clone()), "origin").await.unwrap();
        is_accepted(&first);
        let id = run_id(&first);
        assert_eq!(f.state(id).await.origin, Some(own.clone()));
        // The same key and origin replay the admission; another origin is another command.
        let again = f.admit(&from(own), "origin").await.unwrap();
        assert_eq!(again["replayed"], true);
        let other = from(origin("run_01JD0000000000000000000009"));
        assert_eq!(f.admit(&other, "origin").await.unwrap_err().message(), "conflict");
        assert_eq!(f.runs().await.len(), 1);
        // Execution's first-attachment fence checks the origin the admission recorded.
        assert_eq!(f.run(id).await.unwrap().status, RunStatus::Completed);
    });
}

fn at_ref() -> DirectAdmissionCommand {
    DirectAdmissionCommand {
        git_ref: Some(REF.to_owned()),
        ..command()
    }
}

/// [`at_ref`], only while the ref names `object`.
fn expecting(object: &str) -> DirectAdmissionCommand {
    DirectAdmissionCommand {
        expected_git_ref_object: Some(object.to_owned()),
        ..at_ref()
    }
}

#[test]
fn refuses_a_named_git_ref_the_workspace_cannot_check_out_before_anything_is_admitted() {
    // #883
    local(async {
        let f = fixture().await;
        let error = refused(f.admit(&at_ref(), "ref").await, ErrorCode::NotSupported);
        assert_eq!(error.detail("gitRef"), Some(&json!(REF)));
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.starts(), 0);
    });
}

/// An isolated-roots fixture whose `origin` has `refs/heads/feature`, and a way to move it.
struct Refs {
    f: World,
    upstream: String,
    _dir: TempWorkspace,
    original: String,
    moved: String,
}

impl std::ops::Deref for Refs {
    type Target = World;
    fn deref(&self) -> &World {
        &self.f
    }
}

async fn refs() -> Refs {
    refs_allowing("refs/heads/*").await
}

async fn refs_allowing(allowed: &'static str) -> Refs {
    let f = isolated(vec![allowed]).await;
    let repo = path_of(&f.dir);
    let dir = TempWorkspace::new();
    let upstream = format!("{}/upstream.git", path_of(&dir));
    git(&repo, &["clone", "-q", "--bare", &repo, &upstream]);
    git(&upstream, &["branch", "feature", "main"]);
    git(&repo, &["remote", "add", "origin", &upstream]);
    let moved = git(&repo, &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "moved"]);
    let source = format!("{moved}:refs/heads/moved-source");
    git(&repo, &["push", "-q", "origin", &source]);
    Refs {
        f,
        original: git(&upstream, &["rev-parse", "feature"]),
        upstream,
        _dir: dir,
        moved,
    }
}

fn move_ref(upstream: &str, commit: &str) {
    git(upstream, &["update-ref", REF, commit]);
}

impl Refs {
    fn move_to(&self, commit: &str) {
        move_ref(&self.upstream, commit);
    }

    /// Move the ref on the remote right after the `nth` check of it.
    fn move_after_check(&self, nth: usize) {
        let (upstream, moved) = (self.upstream.clone(), self.moved.clone());
        let checks = Cell::new(0);
        self.tap.after(hook(move |call| {
            if *call == Call::CheckRef {
                checks.set(checks.get() + 1);
                if checks.get() == nth {
                    move_ref(&upstream, &moved);
                }
            }
            Ok(())
        }));
    }

    /// The workspaces that were provisioned.
    fn receipts(&self) -> Vec<String> {
        match self.dir.join(RECEIPTS).exists() {
            true => self.dir.list(RECEIPTS),
            false => Vec::new(),
        }
    }

    async fn workspace(&self, run_id: &str) -> Workspace {
        self.state(run_id).await.workspace
    }

    /// Everything is read as a worker does that knows nothing of a recorded refusal.
    fn forget_refusals(&self) {
        self.tap.read_inputs.replace(Some(Rc::new(|mut inputs| {
            if inputs.workflow_id == REFUSED_WORKFLOW {
                inputs.workflow_id = "unknown".to_owned();
            }
            inputs
        })));
        let unread = |id: &str, stored: Option<Json>| stored.filter(|_| !id.ends_with("-refused"));
        self.tap.read_generation.replace(Some(Rc::new(unread)));
    }

    /// The one path that could create a reserved run: the orchestrator's.
    async fn create_reserved(&self, reserved: &str) -> Result<String> {
        let options = StartRunOptions {
            workflow_id: Some("program".to_owned()),
            admission_run_id: Some(reserved.to_owned()),
            ..StartRunOptions::default()
        };
        self.start_run(options).await
    }
}

#[cfg(target_os = "linux")]
#[test]
fn admits_a_root_run_on_its_own_checkout_of_a_named_git_ref_and_attaches_it() {
    // #883
    local(async {
        let f = refs().await;
        let admitted = f.admit(&at_ref(), "ref-ok").await.unwrap();
        is_accepted(&admitted);
        let id = run_id(&admitted);
        let workspace = f.workspace(id).await;
        let head = git(&f.upstream, &["rev-parse", "feature"]);
        let own = json!({ "runId": id, "ref": REF, "refObject": head });
        assert_includes(&workspace.root_provisioning, own);
        assert_eq!(git(&workspace.cwd, &["rev-parse", "HEAD"]), head);
        assert_eq!(f.run(id).await.unwrap().status, RunStatus::Completed);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_a_run_whose_ref_moved_after_admission_checked_it_finally_never_checking_out_the_new_commit() {
    // #883, #956
    local(async {
        let f = refs().await;
        // The intake check and the reserved preparation's check pass; then the ref moves on the remote
        // before creation provisions it.
        f.move_after_check(2);
        let admitted = f.admit(&at_ref(), "ref-moved").await.unwrap();
        // A distinct, final failure naming the ref (#956), not an incomplete admission to reconcile.
        is_moved(&admitted, REF);
        // Creation was asked for exactly the object admission pinned, and refused the moved ref.
        assert_eq!(f.starts(), 1);
        let asked = &f.launches.starts()[0];
        assert_eq!(asked.git_ref.as_deref(), Some(REF));
        assert_eq!(asked.git_ref_object.as_ref(), Some(&f.original));
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.receipts(), Vec::<String>::new());
        // Reconciling answers the same refusal and creates nothing, even once the ref is back where it
        // was pinned: the reserved run is never created under this key.
        let operation = operation_id(&admitted);
        is_moved(&f.reconcile(operation).await, REF);
        f.move_to(&f.original);
        is_moved(&f.reconcile(operation).await, REF);
        assert_eq!(f.starts(), 1);
        // Admitting again under the same key replays it too.
        is_moved(&f.admit(&at_ref(), "ref-moved").await.unwrap(), REF);
        // Across a rollback to a worker that does not read the refusal (#956 review): the record is the
        // reserved run's private inputs, which every reserving version already treats as "never create
        // this run here". Its recovery answers only the reconcile failure ...
        let reserved = run_id(&admitted);
        f.forget_refusals();
        let unaware = f.reconcile(operation).await;
        is_recoverable(&unaware, "RUN_STATE");
        assert_eq!(run_id(&unaware), reserved);
        f.tap.restore();
        assert_eq!(f.starts(), 1);
        // ... and its creation of the reserved run, the one path that could make it, refuses.
        refused(f.create_reserved(reserved).await, ErrorCode::RunState);
        assert_eq!(f.runs().await, Vec::<String>::new());
        // Back on this version, reconciling answers the final refusal again.
        is_moved(&f.reconcile(operation).await, REF);
        assert_eq!(f.runs().await, Vec::<String>::new());
        f.move_to(&f.moved);
        // A new admission checks again, and pins what the ref names now.
        let fresh = f.admit(&at_ref(), "ref-moved-again").await.unwrap();
        is_accepted(&fresh);
        let workspace = f.workspace(run_id(&fresh)).await;
        let own = json!({ "baseCommit": f.moved, "refObject": f.moved });
        assert_includes(&workspace.root_provisioning, own);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_finally_when_the_ref_is_found_moved_only_when_provisioning_fetches_it() {
    // #956
    local(async {
        let f = refs().await;
        let why = "after it was checked";
        // Every check before creation passes, creation's own included; the ref moves on the remote after
        // that, so only the fetch while provisioning sees it.
        f.move_after_check(3);
        let admitted = f.admit(&at_ref(), "ref-moved-at-fetch").await.unwrap();
        is_moved(&admitted, why);
        assert_eq!(f.tap.times(&Call::CheckRef), 3);
        let (operation, reserved) = (operation_id(&admitted), run_id(&admitted));
        // Creation got as far as the run's own private inputs record; no run was created.
        let inputs = f.stores().execution.get_inputs(reserved).await.unwrap();
        assert_includes(&inputs, json!({ "runId": reserved, "workflowId": "program" }));
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.starts(), 1);
        // Same-key reconciliation and replay answer the same final refusal, even with the ref back.
        is_moved(&f.reconcile(operation).await, why);
        f.move_to(&f.original);
        is_moved(&f.reconcile(operation).await, why);
        is_moved(&f.admit(&at_ref(), "ref-moved-at-fetch").await.unwrap(), why);
        assert_eq!(f.starts(), 1);
        // A worker that does not read the refusal still never creates the run: the run's own inputs
        // record is the existing fence.
        f.forget_refusals();
        let unaware = f.reconcile(operation).await;
        is_recoverable(&unaware, "RUN_STATE");
        assert_eq!(run_id(&unaware), reserved);
        f.tap.restore();
        refused(f.create_reserved(reserved).await, ErrorCode::RunState);
        is_moved(&f.reconcile(operation).await, why);
        assert_eq!(f.starts(), 1);
        assert_eq!(f.runs().await, Vec::<String>::new());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn recovers_an_admission_interrupted_before_its_workspace_receipt_from_the_pinned_ref_object() {
    // #883
    local(async {
        let f = refs().await;
        // Interrupted after the admission material is reserved, before creation provisions anything.
        f.tap.before(crash(|call| *call == Call::StartRun));
        let first = f.admit(&at_ref(), "ref-recover").await.unwrap();
        is_recoverable(&first, "RUN_STATE");
        assert_eq!(f.receipts(), Vec::<String>::new());
        // Recovery admits exactly the pinned object while the ref still names it.
        is_accepted(&f.reconcile(operation_id(&first)).await);
        let asked = f.launches.starts().pop().unwrap();
        assert_eq!(asked.git_ref_object.as_ref(), Some(&f.original));
        let ids = f.runs().await;
        let workspace = f.workspace(&ids[0]).await;
        let own = json!({ "ref": REF, "refObject": f.original, "baseCommit": f.original });
        assert_includes(&workspace.root_provisioning, own);
        assert_eq!(git(&workspace.cwd, &["rev-parse", "HEAD"]), f.original);
        assert_eq!(f.run(&ids[0]).await.unwrap().status, RunStatus::Completed);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn reports_a_refusal_it_could_not_record_as_the_reconcilable_failure_and_decides_again_on_reconcile() {
    // #956
    local(async {
        let f = refs().await;
        f.move_after_check(2);
        // The refusal's record cannot be written this once.
        let records =
            |call: &Call| matches!(call, Call::PutInputs { workflow_id, .. } if workflow_id == REFUSED_WORKFLOW);
        let message = "protected execution record or key could not be written safely";
        f.tap.before(failing_once(records, message));
        let admitted = f.admit(&at_ref(), "ref-moved-unrecorded").await.unwrap();
        // Not final: nothing durable says so.
        is_recoverable(&admitted, "RUN_STATE");
        // The ref is still moved: reconciling refuses it again, records it, and that is final.
        let again = f.reconcile(operation_id(&admitted)).await;
        is_recoverable(&again, "GIT_REF_MOVED");
        assert_eq!(f.starts(), 2);
        assert_eq!(f.runs().await, Vec::<String>::new());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_finally_when_the_ref_moves_before_an_interrupted_admission_is_recovered() {
    // #956
    local(async {
        let f = refs().await;
        f.tap.before(crash(|call| *call == Call::StartRun));
        let first = f.admit(&at_ref(), "ref-recover-moved").await.unwrap();
        // An interruption is not final: it is reconciled.
        is_recoverable(&first, "RUN_STATE");
        // The ref moves before recovery: recovery refuses the moved ref, and that is final.
        f.move_to(&f.moved);
        is_recoverable(&f.reconcile(operation_id(&first)).await, "GIT_REF_MOVED");
        let starts = f.launches.starts();
        let asked = starts.last().unwrap();
        assert_eq!(asked.git_ref_object.as_ref(), Some(&f.original));
        f.move_to(&f.original);
        is_recoverable(&f.reconcile(operation_id(&first)).await, "GIT_REF_MOVED");
        assert_eq!(f.starts(), starts.len());
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.receipts(), Vec::<String>::new());
    });
}

#[test]
fn refuses_an_origin_that_is_not_canonical_ids_before_anything_is_claimed_or_admitted() {
    // #883
    local(async {
        let f = fixture().await;
        for (workspace_id, run_id) in [
            ("workspace", "run_01JD0000000000000000000000"),
            ("8c1f2d3e-0a4b-4c5d-8e6f-7a8b9c0d1e2f", "private-token-value"),
        ] {
            let origin = from_value(json!({ "workspaceId": workspace_id, "runId": run_id })).unwrap();
            let answer = f.admit(&from(origin), "bad-origin").await;
            refused(answer, ErrorCode::WorkflowInputInvalid);
        }
        assert_eq!(f.service.claims.batch().await, Vec::<String>::new());
        assert_eq!(f.runs().await, Vec::<String>::new());
    });
}

/// The gate `freeze`, which refuses every run.
#[derive(Default)]
struct Freeze {
    asked: RefCell<Vec<HookEventName>>,
}

#[async_trait(?Send)]
impl LifecycleGateRunner for Freeze {
    fn has(&self, name: HookEventName) -> bool {
        name == HookEventName::RunAdmit
    }

    async fn decide(
        &self,
        event: RawLifecycleEvent,
        _: HookDecisionValue,
        _: Option<AbortSignal>,
    ) -> Result<GateVerdict> {
        self.asked.borrow_mut().push(event.name);
        Ok(GateVerdict {
            decision: HookDecisionValue::Block,
            decided_by: Some(GateDecidedBy {
                gate_id: "freeze".to_owned(),
                ..GateDecidedBy::default()
            }),
            answers: Vec::new(),
            failures: Vec::new(),
        })
    }
}

#[test]
fn records_a_run_admit_refusal_as_the_admissions_final_hook_refused_writing_nothing_of_the_run() {
    // #1940
    local(async {
        let f = fixture().await;
        let freeze = Rc::new(Freeze::default());
        f.orchestrator.lifecycle_gates.set(Some(freeze.clone()));
        let admitted = f.admit(&command(), "hook-refused").await.unwrap();
        let failure = json!({ "code": "HOOK_REFUSED", "message": "run.admit gate freeze refused the run" });
        let refusal = json!({ "state": "recoverable-failure", "failure": failure });
        let refusal = json!({ "state": "resolved", "result": refusal });
        assert_includes(&admitted, refusal.clone());
        assert_eq!(*freeze.asked.borrow(), [HookEventName::RunAdmit]);
        assert_eq!(f.runs().await, Vec::<String>::new());
        // Reconciling answers the same refusal and asks no gate again: the reserved run is never created.
        assert_includes(&f.reconcile(operation_id(&admitted)).await, refusal);
        assert_eq!(*freeze.asked.borrow(), [HookEventName::RunAdmit]);
        assert_eq!(f.runs().await, Vec::<String>::new());
    });
}

// An expected ref object and a per-admission ref allowance (#1852).

#[cfg(target_os = "linux")]
#[test]
fn admits_only_while_the_ref_names_the_expected_object_and_pins_exactly_it() {
    local(async {
        let f = refs().await;
        let admitted = f.admit(&expecting(&f.original), "expected-ok").await.unwrap();
        is_accepted(&admitted);
        let workspace = f.workspace(run_id(&admitted)).await;
        let own = json!({ "ref": REF, "refObject": f.original, "baseCommit": f.original });
        assert_includes(&workspace.root_provisioning, own);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_finally_when_the_ref_names_another_object_even_after_it_moves_back_to_the_expected_one() {
    local(async {
        let f = refs().await;
        f.move_to(&f.moved);
        let command = expecting(&f.original);
        let admitted = f.admit(&command, "expected-moved").await.unwrap();
        is_moved(&admitted, REF);
        // Nothing was created or provisioned: creation was never asked for.
        assert_eq!(f.starts(), 0);
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.receipts(), Vec::<String>::new());
        // Final for the key: the same command replays the refusal, and so does reconciling, even with
        // the ref back on the expected object.
        f.move_to(&f.original);
        is_moved(&f.admit(&command, "expected-moved").await.unwrap(), REF);
        is_moved(&f.reconcile(operation_id(&admitted)).await, REF);
        assert_eq!(f.starts(), 0);
        assert_eq!(f.runs().await, Vec::<String>::new());
        // Another expected object under the same key is a different command: a conflict, no run.
        let other = f.admit(&expecting(&f.moved), "expected-moved").await;
        assert_eq!(other.unwrap_err().message(), "conflict");
    });
}

#[test]
fn refuses_an_expected_object_without_a_ref_or_one_that_is_not_a_full_object_id_before_claiming() {
    local(async {
        let f = refs().await;
        let without_ref = DirectAdmissionCommand {
            git_ref: None,
            ..expecting(&f.original)
        };
        for command in [
            without_ref,
            expecting(&f.original[..12]),
            expecting(&f.original.to_uppercase()),
        ] {
            let answer = f.admit(&command, "expected-invalid").await;
            refused(answer, ErrorCode::WorkflowInputInvalid);
        }
        assert_eq!(f.service.claims.batch().await, Vec::<String>::new());
        assert_eq!(f.runs().await, Vec::<String>::new());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn allows_the_runs_own_ref_beyond_the_allowed_refs_only_for_the_admission_whose_authority_names_it() {
    local(async {
        let f = refs_allowing("refs/heads/main").await;
        let command = expecting(&f.original);
        // The administrator's list does not allow it, and a caller cannot widen it.
        let error = refused(f.admit(&command, "plain").await, ErrorCode::NotSupported);
        assert_eq!(error.detail("gitRef"), Some(&json!(REF)));
        // An allowance for some other ref, a pattern, or another object allows nothing and admits nothing.
        for (git_ref, object) in [
            ("refs/heads/other", &f.original),
            ("refs/heads/*", &f.original),
            (REF, &f.moved),
        ] {
            let owner = f.owner.allowing(git_ref, object);
            let answer = f.service.admit(&command, "other", &owner).await;
            refused(answer, ErrorCode::RunState);
        }
        assert_eq!(f.starts(), 0);
        // Trusted composition names exactly this ref and object for this admission.
        let trusted = f.owner.allowing(REF, &f.original);
        let admitted = f.service.admit(&command, "trusted", &trusted).await.unwrap();
        is_accepted(&admitted);
        let asked = &f.launches.starts()[0];
        assert_eq!(asked.git_ref.as_deref(), Some(REF));
        assert_eq!(asked.git_ref_object.as_ref(), Some(&f.original));
        assert_eq!(asked.allowed_git_ref, Some(allowance(REF, &f.original)));
        let id = run_id(&admitted);
        let own = json!({ "ref": REF, "refObject": f.original });
        assert_includes(&f.workspace(id).await.root_provisioning, own);
        let again = f.service.admit(&command, "trusted", &trusted).await.unwrap();
        assert_eq!(again, replayed(&admitted));
        // A replay is answered only under the same allowance: not without it, not with another object.
        for owner in [f.owner.clone(), f.owner.allowing(REF, &f.moved)] {
            let answer = f.service.admit(&command, "trusted", &owner).await;
            refused(answer, ErrorCode::RunState);
        }
        // The allowance was for that admission: the next one without it is refused again.
        refused(f.admit(&command, "after").await, ErrorCode::NotSupported);
        assert_eq!(f.runs().await, [id]);
    });
}

/// TypeScript also refuses an allowance that is a ref alone, or has no object: a [`GitRefAllowance`]
/// has both.
///
/// [`GitRefAllowance`]: orrery_model::submission::GitRefAllowance
#[cfg(target_os = "linux")]
#[test]
fn refuses_a_malformed_allowance_and_an_allowance_for_a_command_without_its_expected_object_before_claiming() {
    local(async {
        let f = refs_allowing("refs/heads/main").await;
        let exact = expecting(&f.original);
        let cases = [
            // An allowance whose object is abbreviated, or not lowercase.
            (&exact, f.original[..12].to_owned()),
            (&exact, f.original.to_uppercase()),
            // A full allowance, but the command does not expect its object: the ref would admit whatever
            // it names.
            (&at_ref(), f.original.clone()),
            // An allowance with nothing to allow.
            (&command(), f.original.clone()),
        ];
        for (i, (command, object)) in cases.iter().enumerate() {
            let owner = f.owner.allowing(REF, object);
            let answer = f.service.admit(command, &format!("ref-only-{i}"), &owner).await;
            refused(answer, ErrorCode::RunState);
        }
        assert!(f.tap.times(&Call::Capture) > 0);
        assert_eq!(f.starts(), 0);
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.receipts(), Vec::<String>::new());
        // Nothing was claimed: each key is still free for the exact pair.
        assert_eq!(f.service.claims.batch().await, Vec::<String>::new());
        let owner = f.owner.allowing(REF, &f.original);
        is_accepted(&f.service.admit(&exact, "ref-only-0", &owner).await.unwrap());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_finally_creating_nothing_when_an_allowed_ref_no_longer_names_the_allowances_object() {
    local(async {
        let f = refs_allowing("refs/heads/main").await;
        f.move_to(&f.moved);
        let trusted = f.owner.allowing(REF, &f.original);
        let command = expecting(&f.original);
        let admitted = f.service.admit(&command, "allowed-moved", &trusted).await.unwrap();
        is_recoverable(&admitted, "GIT_REF_MOVED");
        assert_eq!(f.starts(), 0);
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.receipts(), Vec::<String>::new());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn never_creates_or_provisions_a_run_from_an_allowance_with_a_pin_other_than_its_object() {
    local(async {
        let f = refs_allowing("refs/heads/main").await;
        f.move_to(&f.moved);
        // Below admission too: creation and the provider take the allowance only with its own object.
        let allowed_git_ref = Some(allowance(REF, &f.original));
        let options = StartRunOptions {
            workflow_id: Some("program".to_owned()),
            git_ref: Some(REF.to_owned()),
            git_ref_object: Some(f.moved.clone()),
            allowed_git_ref: allowed_git_ref.clone(),
            ..StartRunOptions::default()
        };
        let created = f.start_run(options).await;
        refused(created, ErrorCode::RunState);
        let provider = f.orchestrator.workspace_provider.get();
        let provided = provider.provision(ProvisionInput {
            run_id: "run_00000000-0000-4000-8000-000000000001".to_owned(),
            workflow_id: "program".to_owned(),
            git_ref: Some(REF.to_owned()),
            git_ref_object: Some(f.moved.clone()),
            allowed_git_ref,
            ..ProvisionInput::default()
        });
        let error = provided.await.unwrap_err();
        assert!(error.message().contains("allowance is for another object"), "{error:?}");
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.receipts(), Vec::<String>::new());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn recovers_an_interrupted_allowed_admission_only_under_an_authority_that_carries_the_same_allowance() {
    local(async {
        let f = refs_allowing("refs/heads/main").await;
        let trusted = f.owner.allowing(REF, &f.original);
        f.tap.before(crash(|call| *call == Call::StartRun));
        let command = expecting(&f.original);
        let first = f.service.admit(&command, "allowed-recover", &trusted).await.unwrap();
        is_recoverable(&first, "RUN_STATE");
        // Without the allowance, or with the same ref but another object, recovery creates nothing; it
        // stays reconcilable.
        for owner in [f.owner.clone(), f.owner.allowing(REF, &f.moved)] {
            let answer = f.service.reconcile(operation_id(&first), &owner).await;
            is_recoverable(&answer.unwrap(), "RUN_STATE");
        }
        assert_eq!(f.starts(), 1);
        assert_eq!(f.runs().await, Vec::<String>::new());
        let recovered = f.service.reconcile(operation_id(&first), &trusted).await;
        is_accepted(&recovered.unwrap());
        let asked = f.launches.starts().pop().unwrap();
        assert_eq!(asked.git_ref_object.as_ref(), Some(&f.original));
        assert_eq!(asked.allowed_git_ref, Some(allowance(REF, &f.original)));
        let ids = f.runs().await;
        let [id] = ids.as_slice() else { panic!("{ids:?}") };
        let own = json!({ "ref": REF, "refObject": f.original });
        assert_includes(&f.workspace(id).await.root_provisioning, own);
    });
}

/// Without a key nothing bounds the command before its run is created. Comparing it with its own record
/// then refuses it, so its receipt is never an accepted one.
#[test]
fn never_accepts_an_admission_without_a_key_whose_command_is_past_the_bounds_of_a_comparison() {
    let nested = |levels| (0..levels).fold(json!(1), |inner, _| json!([inner]));
    for (vars, accepted) in [
        (json!({ "text": "x".repeat(200 * 1024), "deep": nested(30) }), true),
        (json!({ "text": "x".repeat(256 * 1024) }), false),
        (json!({ "deep": nested(32) }), false),
    ] {
        local(async {
            let f = fixture().await;
            let command = DirectAdmissionCommand {
                vars: vars.as_object().cloned(),
                ..command()
            };
            let direct = &f.service.direct;
            let first = direct.admit_run(&command, RetryOptions::default(), f.owner.clone());
            let first = to_value(&first.await.unwrap());
            let again = f.reconcile(operation_id(&first)).await;
            for answer in [&first, &again] {
                if accepted {
                    is_accepted(answer);
                } else {
                    is_recoverable(answer, "RUN_STATE");
                }
            }
            assert_eq!(f.runs().await, [run_id(&first)]);
            assert_eq!(f.starts(), 1);
            let keyed = f.admit(&command, "intent").await;
            assert_eq!(keyed.is_ok(), accepted);
            if let Err(error) = keyed {
                assert!(error.is(ErrorCode::WorkflowInputInvalid));
                assert_eq!(f.starts(), 1);
            }
        });
    }
}
