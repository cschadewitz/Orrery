//! From packages/daemon/test/continuation-admission-transport.test.ts: real tokens and durable stores,
//! no permissive continuation authority fixture. The methods are called as the daemon dispatches
//! them; what HTTP and the socket add to that is the server's.

use std::cell::Cell;
use std::rc::Rc;

use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_admission::launch::{LaunchSelection, Launches};
use orrery_admission::revision::runtime::{RevisionRuntime, RevisionRuntimeOptions};
use orrery_auth::credentials::{IssueOptions, Issued};
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{Json, OrreryError, Result, json};
use orrery_control::continuation_admission::*;
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_model::*;
use orrery_run::orchestrator::{Orchestrator, StartRunOptions, run_lease_resource};
use orrery_store::file_stores;
use orrery_sys::identity::{liveness_domain, machine_tag};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::continuations::*;
use crate::support::launches::generate;
use crate::support::operator::{Desk, Installed, WORKSPACE, live, target};
use crate::support::people::{People, actor_of, granted, preset, scope};
use crate::support::runs::{Runs, of_type};
use crate::support::runtime::{control, runtime_in};
use crate::support::stores::Watched;
use crate::support::{code, refusal};

/// The workflow of these runs, with a gate that a person can also ask changes at.
const REVISION: &str = "
id: continuation
name: Continuation
version: '1'
start: start
nodes:
  start: {type: start}
  gate:
    type: gate
    question: Go?
    options: [go, changes]
    revision:
      actionId: changes
      destinationNodeId: revise
      payload: {kind: text, maxBytes: 1024}
      composition: replace-revision-slot
  work: {type: 'custom:work'}
  revise: {type: agent, agent: worker, prompt: Original}
  end: {type: end}
edges:
  - {from: start, to: gate}
  - {from: gate, to: work, when: \"choice == 'go'\"}
  - {from: gate, to: revise, when: \"choice == 'changes'\"}
  - {from: revise, to: end}
  - {from: work, to: end}
";

#[derive(Clone, Copy, Default)]
struct Setup {
    manual_dispatch: bool,
    revision: bool,
}

const MANUAL: Setup = Setup {
    manual_dispatch: true,
    revision: false,
};

/// One start of the daemon over the store directory.
struct Daemon {
    stores: Watched,
    people: People,
    orc: Rc<Runs>,
    generations: Rc<ConfigurationGenerations>,
    runtime: Rc<DaemonExecutionRuntime>,
    model: Rc<ContinuationAdmissionModel>,
    desk: Rc<Desk>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.runtime.close();
    }
}

impl Daemon {
    async fn boot(people: People, work: &Rc<Work>, setup: Setup) -> Self {
        let dir = directory(&people.dir);
        let stores = Watched::over(file_stores(&dir, None, None).unwrap());
        let workflow = if setup.revision { REVISION } else { WORKFLOW };
        let orc = orchestrator(&stores.stores, workflow, work.executors());
        let runtime = runtime_in(WORKSPACE, "transport-test", orc.clone(), &people);
        orc.engine.live_input.set(Some(runtime.clone()));
        if setup.revision {
            let revisions = RevisionRuntime::new(RevisionRuntimeOptions {
                stores: orc.stores().clone(),
                authorize_execution: runtime.clone(),
                clock: None,
                stale: None,
            });
            orc.engine.revision_runtime.set(Some(Rc::new(revisions.unwrap())));
        }
        let agents = match setup.revision {
            true => json!([{ "id": "worker", "command": "unused" }]),
            false => json!([]),
        };
        let generations = generate(&orc, json!({ "agents": agents })).await;
        let schedule = setup.manual_dispatch.then(|| -> Schedule { Rc::new(drop) });
        let parts = Parts {
            dir,
            execution: stores.stores.execution.clone(),
            execution_runtime: runtime.clone(),
            runtime_activity: None,
            schedule,
        };
        let model = model(orc.clone(), parts);
        let installed = Installed {
            continuations: Some(model.clone()),
            ..Installed::default()
        };
        let desk = Desk::open(orc.clone(), &control(orc.clone()), &people, installed);
        Daemon {
            stores,
            people,
            orc,
            generations,
            runtime,
            model,
            desk,
        }
    }

    async fn call(&self, caller: &Issued, method: &str, params: &Json) -> Result<Json> {
        self.desk.call(caller, method, params.clone()).await
    }

    fn access(&self, caller: &Issued) -> ContinuationAccess {
        let principal = self.people.current(&caller.credential.id);
        ContinuationAccess {
            current: live(&self.people.credentials, &caller.credential.id),
            workspace_id: WORKSPACE.to_owned(),
            authorizer: self.desk.authorizer.clone(),
            execution_authority: Some(self.desk.authorizer.execution_resume_authority(&principal)),
        }
    }

    /// What `runs.get` tells this caller to continue from.
    async fn boundary(&self, caller: &Issued, run_id: &str) -> Result<Option<String>> {
        self.model.expected_boundary(run_id, self.access(caller)).await
    }

    async fn recover(&self) -> Result<()> {
        self.desk.recover(&self.model).await
    }

    async fn markers(&self, run_id: &str) -> Vec<Json> {
        sealed_markers(&self.stores.stores, run_id).await
    }
}

struct Fixture {
    first: Daemon,
    alice: Issued,
    owner: Issued,
    observer: Issued,
    outsider: Issued,
    control_only: Issued,
    work: Rc<Work>,
    setup: Setup,
    run: String,
    input: String,
    params: Json,
}

fn grants(principal: &str) -> IssueOptions {
    use Permission::*;
    granted(
        principal,
        &[RunsRead, RunsControl, InputsAnswer, RunsStart],
        scope("continuation", RunScope::Owned),
    )
}

/// The grants of alice, but only these permissions.
fn limited(permissions: &[Permission]) -> IssueOptions {
    IssueOptions {
        permissions: Some(permissions.to_vec()),
        ..grants("alice")
    }
}

async fn fixture(setup: Setup) -> Fixture {
    let people = People::new();
    let alice = people.issue(grants("alice")).await;
    let owner = people.issue(preset("owner", PresetName::Owner)).await;
    let all = scope("continuation", RunScope::All);
    let observer = people.issue(granted("observer", &[Permission::RunsRead], all)).await;
    let outsider = people.issue(grants("outsider")).await;
    let control_only = [Permission::RunsRead, Permission::RunsControl];
    let control_only = people.issue(limited(&control_only)).await;
    let work = Work::new(Rc::new(Cell::new(1)));
    let first = Daemon::boot(people, &work, setup).await;
    let launch = first
        .generations
        .capture_launch(LaunchSelection::workflow("continuation"))
        .await
        .unwrap();
    let options = StartRunOptions {
        actor: Some(actor_of(&alice)),
        ..StartRunOptions::default()
    };
    let run = launch.start_run(options).await.unwrap();
    first.people.own(&run, "alice").await;
    assert_eq!(first.orc.run(&run).await.unwrap().run.status, RunStatus::Paused);
    let state = first.orc.get_state(&run).await.unwrap();
    let input = state.human_inputs.values().next().unwrap().id.clone();
    let boundary = first.boundary(&alice, &run).await.unwrap().expect("a boundary");
    let token = boundary.strip_prefix("cb1_").expect("a boundary token");
    let safe = |letter: char| letter.is_ascii_alphanumeric() || letter == '_' || letter == '-';
    assert!(token.len() == 43 && token.chars().all(safe), "{boundary}");
    let params = json!({
        "command": {
            "runId": run,
            "expectedBoundary": boundary,
            "decision": { "requestId": input, "optionId": "go", "note": "private-note-SECRET" },
        },
        "retry": { "idempotencyKey": "same-intent" },
    });
    Fixture {
        first,
        alice,
        owner,
        observer,
        outsider,
        control_only,
        work,
        setup,
        run,
        input,
        params,
    }
}

impl Fixture {
    /// The daemon starts again over the same directory.
    async fn boot(&self) -> Daemon {
        Daemon::boot(self.first.people.again(), &self.work, self.setup).await
    }

    async fn call(&self, method: &str, params: &Json) -> Result<Json> {
        self.first.call(&self.alice, method, params).await
    }

    async fn admit(&self) -> Json {
        let admitted = self.call("runs.continue", &self.params).await.unwrap();
        assert_eq!(admitted["state"], "resolved");
        admitted
    }

    /// `{ target, ...params }`.
    fn operator(&self) -> Json {
        with(&self.params, json!({ "target": target() }))
    }

    async fn answer(&self) -> Option<String> {
        let state = self.first.orc.get_state(&self.run).await.unwrap();
        state.human_inputs[&self.input].answer.clone()
    }

    fn effects(&self) -> usize {
        self.work.count()
    }
}

fn with(params: &Json, more: Json) -> Json {
    let mut params = params.clone();
    let fields = params.as_object_mut().unwrap();
    fields.extend(more.as_object().unwrap().clone());
    params
}

fn inspect(admitted: &Json) -> Json {
    json!({ "continuationId": admitted["result"]["continuationId"] })
}

#[test]
fn operator_continuation_aliases_preserve_real_receipt_and_one_attachment() {
    local(async {
        let f = fixture(Setup::default()).await;
        let expected = f.first.boundary(&f.alice, &f.run).await.unwrap();
        assert_eq!(json!(expected), f.params["command"]["expectedBoundary"]);
        let receipt = f.call("operator.continueRun", &f.operator()).await.unwrap();
        assert_eq!(receipt["state"], "resolved");
        f.work.entered.wait().await;
        assert_eq!(f.effects(), 1);
        let replayed = f.call("operator.continueRun", &f.operator()).await.unwrap();
        assert_eq!(replayed, with(&receipt, json!({ "replayed": true })));
        let lookup = with(&inspect(&receipt), json!({ "target": target() }));
        assert_includes(
            &f.call("operator.continuation", &lookup).await.unwrap(),
            inspect(&receipt),
        );
        assert_eq!(
            code(f.call("operator.reconcileContinuation", &lookup).await),
            "RUN_LEASED"
        );
        assert_eq!(f.effects(), 1);
        f.work.finish.release();
        f.first.model.drain().await;
        let settled = f.call("operator.reconcileContinuation", &lookup).await.unwrap();
        assert_includes(&settled, with(&inspect(&receipt), json!({ "state": "settled" })));
        assert_eq!(f.effects(), 1);
    });
}

#[test]
fn operator_refuses_fresh_revision_action_continuation_without_consuming_its_key() {
    local(async {
        let setup = Setup {
            manual_dispatch: true,
            revision: true,
        };
        let f = fixture(setup).await;
        let params = f.operator();
        let mut changes = params.clone();
        changes["command"]["decision"]["optionId"] = json!("changes");
        assert_eq!(
            code(f.call("operator.continueRun", &changes).await),
            "CONTINUATION_STALE"
        );
        let reserved = entries(&f.first.people.dir.join("admission-retries"));
        assert!(reserved.is_empty(), "{reserved:?}");
        // A revision action needs revision input; rejecting it must leave this key usable.
        for replayed in [false, true] {
            let admitted = f.call("operator.continueRun", &params).await.unwrap();
            assert_includes(&admitted, json!({ "state": "resolved", "replayed": replayed }));
        }
        assert_eq!(f.effects(), 0);
    });
}

#[test]
fn operator_rejects_terminal_revision_continuation_without_publishing_a_durable_retry_reservation() {
    local(async {
        let setup = Setup {
            manual_dispatch: false,
            revision: true,
        };
        let f = fixture(setup).await;
        let (params, dir) = (f.operator(), f.first.people.dir.clone());
        let original = f.call("operator.continueRun", &params).await.unwrap();
        assert_eq!(original["state"], "resolved");
        f.work.entered.wait().await;
        f.work.finish.release();
        f.first.model.drain().await;
        let state = f.first.orc.get_state(&f.run).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Completed);
        assert!(!of_type(&f.first.orc.log(&f.run).await, "revision.recorded").is_empty());
        // Inspect the host's actual catalog, encrypted generations and run journal,
        // independently of the response or its authorized read projection.
        let before = IntentFiles::of(&dir);
        let catalog = dir.read("admission-retries/catalog.json");
        for attempt in 0..4 {
            let refused = if attempt < 2 {
                let retry = json!({ "retry": { "idempotencyKey": "fresh-terminal-revision" } });
                f.call("operator.continueRun", &with(&params, retry)).await
            } else {
                f.call("runs.continue", &with(&f.params, json!({ "retry": {} }))).await
            };
            assert_eq!(code(refused), "CONTINUATION_STALE");
            assert_eq!(dir.read("admission-retries/catalog.json"), catalog);
            before.assert_kept(&dir);
        }
        let replayed = f.call("operator.continueRun", &params).await.unwrap();
        assert_eq!(replayed, with(&original, json!({ "replayed": true })));
        f.first.model.drain().await;
        before.assert_kept(&dir);
        assert_eq!(f.effects(), 1);
        let lease = f
            .first
            .stores
            .stores
            .leases
            .get(&run_lease_resource(&f.run))
            .await
            .unwrap();
        assert_eq!(lease, None);
    });
}

#[test]
fn authenticates_context_validates_schemas_and_promptly_accepts_once_while_execution_blocks() {
    local(async {
        let f = fixture(Setup::default()).await;
        let injected = with(&f.params, json!({ "actor": { "principalId": "owner" } }));
        assert_eq!(code(f.call("runs.continue", &injected).await), "PROTOCOL_MESSAGE");
        let admitted = f.admit().await;
        assert_eq!(admitted["result"]["state"], "accepted");
        f.work.entered.wait().await;
        assert_eq!(f.effects(), 1);
        for _ in 0..2 {
            let again = f.call("runs.continue", &f.params).await.unwrap();
            assert_eq!(again["operationId"], admitted["operationId"]);
            assert_includes(
                &again,
                json!({ "state": "resolved", "replayed": true, "result": inspect(&admitted) }),
            );
        }
        let mut different = f.params.clone();
        different["command"]["decision"]["note"] = json!("different");
        assert_eq!(code(f.call("runs.continue", &different).await), "RETRY_CONFLICT");
        let inspect = inspect(&admitted);
        let seen = f.first.call(&f.observer, "continuations.get", &inspect).await.unwrap();
        assert_eq!(seen["state"], "accepted");
        let refused = f.first.call(&f.observer, "continuations.reconcile", &inspect).await;
        assert_eq!(code(refused), "AUTH_FORBIDDEN");
        assert!(f.first.call(&f.outsider, "continuations.get", &inspect).await.is_err());
        f.work.finish.release();
        f.first.model.drain().await;
        assert_eq!(f.call("continuations.get", &inspect).await.unwrap()["state"], "settled");
        assert_eq!(f.first.boundary(&f.alice, &f.run).await.unwrap(), None);
        let markers = f.first.markers(&f.run).await;
        assert_eq!(decided(&markers), 1);
        assert_eq!(f.effects(), 1);
        assert_includes(
            &markers[0]["payload"]["entry"],
            json!({
                "actor": { "principalId": "alice", "credentialId": f.alice.credential.id },
                "workspaceId": WORKSPACE,
            }),
        );
        let public = orrery_js::json::stringify(&f.first.orc.log(&f.run).await);
        assert!(!public.contains("private-note-SECRET"));
    });
}

#[test]
fn omits_tokens_for_unsupported_runs_and_denied_reads_and_enforces_grants_before_malformed_diagnostics() {
    local(async {
        let f = fixture(MANUAL).await;
        let nonsense = json!({ "nonsense": true });
        for method in ["runs.continue", "continuations.reconcile"] {
            let refused = f.first.call(&f.observer, method, &nonsense).await;
            assert_eq!(code(refused), "AUTH_FORBIDDEN");
        }
        let refused = f.first.call(&f.control_only, "runs.continue", &f.params).await;
        assert_eq!(code(refused), "AUTH_FORBIDDEN");
        assert_eq!(code(f.first.boundary(&f.outsider, &f.run).await), "AUTH_FORBIDDEN");
        let legacy = StartRunOptions {
            workflow_id: Some("continuation".to_owned()),
            parent_run_id: Some(f.run.clone()),
            parent_step_run_id: Some("child".to_owned()),
            ..StartRunOptions::default()
        };
        let legacy = f.first.orc.start_run(legacy, None).await.unwrap();
        f.first.orc.run(&legacy).await.unwrap();
        assert_eq!(f.first.boundary(&f.owner, &legacy).await.unwrap(), None);
        assert_eq!(f.answer().await, None);
        assert_eq!(f.effects(), 0);
    });
}

#[test]
fn another_daemon_reads_a_dedicated_receipt_without_continuation_mutations() {
    local(async {
        let f = fixture(MANUAL).await;
        let admitted = f.admit().await;
        let reader = f.boot().await;
        let read = reader.call(&f.observer, "continuations.get", &inspect(&admitted)).await;
        assert_eq!(read.unwrap(), admitted["result"]);
        assert_eq!(f.effects(), 0);
    });
}

#[test]
fn startup_recovers_only_stored_original_credential_never_owner_fallback() {
    local(async {
        for rotated in [false, true] {
            let f = fixture(MANUAL).await;
            let admitted = f.admit().await;
            let inspect = inspect(&admitted);
            let replacement = match rotated {
                true => Some(f.first.people.rotate(&f.alice).await),
                false => None,
            };
            let restarted = f.boot().await;
            restarted.recover().await.unwrap();
            if let Some(replacement) = &replacement {
                let blocked = restarted.call(&f.owner, "continuations.get", &inspect).await.unwrap();
                assert_includes(
                    &blocked,
                    json!({ "state": "blocked", "blockedReason": "authority-unavailable" }),
                );
                assert_eq!(f.effects(), 0);
                let old = restarted.call(&f.alice, "runs.continue", &f.params).await;
                assert_eq!(code(old), "AUTH_INVALID");
                let replay = restarted.call(replacement, "runs.continue", &f.params).await.unwrap();
                assert_eq!(replay["operationId"], admitted["operationId"]);
                assert_includes(&replay, json!({ "state": "resolved", "replayed": true }));
                let refused = restarted
                    .call(&f.control_only, "continuations.reconcile", &inspect)
                    .await;
                assert_eq!(code(refused), "AUTH_FORBIDDEN");
                let taken = restarted.call(replacement, "continuations.reconcile", &inspect).await;
                assert_eq!(taken.unwrap()["state"], "accepted");
            }
            f.work.entered.wait().await;
            assert_eq!(f.effects(), 1);
            f.work.finish.release();
            restarted.model.drain().await;
            let ended = restarted
                .call(&f.observer, "continuations.get", &inspect)
                .await
                .unwrap();
            assert_eq!(ended["state"], "settled");
            assert_eq!(decided(&restarted.markers(&f.run).await), 1);
            f.first.people.revoke(&f.observer).await;
            let refused = restarted.call(&f.observer, "continuations.get", &inspect).await;
            assert_eq!(code(refused), "AUTH_INVALID");
        }
    });
}

#[test]
fn inspection_refuses_uncertain_journal_durability_without_writing_or_executing() {
    local(async {
        let f = fixture(MANUAL).await;
        let admitted = f.admit().await;
        let before = f.first.orc.log(&f.run).await;
        let events = &f.first.stores.events;
        events.append_unique.forget();
        events.synchronize.forget();
        events
            .synchronize
            .always(|_, _| async { Err(OrreryError::plain("simulated fsync failure")) });
        let refused = f
            .first
            .call(&f.observer, "continuations.get", &inspect(&admitted))
            .await;
        let refused = refusal(refused);
        assert_eq!(refused.code, "RUN_STATE");
        assert_includes(&refused.details, json!({ "uncertain": true, "recovery": "reconcile" }));
        let (run, correlation) = events.synchronize.calls().remove(0);
        assert_eq!(
            (run, json!(correlation)["kind"].clone()),
            (f.run.clone(), json!("continuation"))
        );
        assert_eq!(events.append_unique.count(), 0);
        assert_eq!(f.first.orc.log(&f.run).await, before);
        assert_eq!(f.effects(), 0);
    });
}

#[test]
fn rechecks_real_credential_revocation_inside_the_durable_admission_fence() {
    local(async {
        let f = fixture(MANUAL).await;
        let (credentials, id) = (f.first.people.credentials.clone(), f.alice.credential.id.clone());
        f.first.stores.execution.add_sensitivity.always(move |_, add| {
            let (credentials, id) = (credentials.clone(), id.clone());
            async move {
                add.await?;
                credentials.revoke(&id).await.map(drop)
            }
        });
        assert_eq!(code(f.call("runs.continue", &f.params).await), "AUTH_INVALID");
        assert_eq!(f.answer().await, None);
        assert_eq!(markers(&f.first.stores.stores, &f.run, 10).await, Vec::<Json>::new());
        assert_eq!(f.effects(), 0);
    });
}

#[test]
fn startup_does_not_recover_revoked_original_authority_through_a_valid_owner_credential() {
    local(async {
        let f = fixture(MANUAL).await;
        let admitted = f.admit().await;
        f.first.people.revoke(&f.alice).await;
        let restarted = f.boot().await;
        restarted.recover().await.unwrap();
        let blocked = restarted
            .call(&f.owner, "continuations.get", &inspect(&admitted))
            .await
            .unwrap();
        assert_includes(
            &blocked,
            json!({ "state": "blocked", "blockedReason": "authority-unavailable" }),
        );
        assert_eq!(f.effects(), 0);
        assert_eq!(decided(&restarted.markers(&f.run).await), 1);
    });
}

/// The power went while a tick held the catalog mutex: the directory survived, its owner token's bytes
/// did not (a zero-byte file).
fn torn_lock(f: &Fixture, token: &str) {
    let lock = f.first.people.dir.join("admission-retries/catalog.lock");
    std::fs::create_dir(&lock).unwrap();
    std::fs::write(lock.join(format!("owner.{}.{token}.json", std::process::id())), "").unwrap();
}

#[test]
fn startup_after_a_power_loss_clears_the_torn_lock_and_recovers_the_signed_in_clients_continuation_1197() {
    let (Some(_), Some(machine)) = (liveness_domain(), machine_tag()) else {
        return;
    };
    local(async {
        let f = fixture(MANUAL).await;
        let admitted = f.admit().await;
        // Its name records the boot it was taken in.
        torn_lock(
            &f,
            &format!("00000000000040008000000000001197-{machine}-0b5e55ed-0000-4000-8000-000000001197"),
        );
        let restarted = f.boot().await;
        restarted.recover().await.unwrap();
        f.work.entered.wait().await;
        f.work.finish.release();
        restarted.model.drain().await;
        let ended = restarted
            .call(&f.owner, "continuations.get", &inspect(&admitted))
            .await
            .unwrap();
        assert_eq!(ended["state"], "settled");
        assert_eq!(f.effects(), 1);
        let left = entries(&f.first.people.dir.join("admission-retries"));
        assert!(!left.contains(&"catalog.lock".to_owned()), "{left:?}");
    });
}

#[test]
fn startup_leaves_a_torn_lock_that_names_no_earlier_boot_in_place_rather_than_guessing_1197() {
    local(async {
        let f = fixture(MANUAL).await;
        f.admit().await;
        torn_lock(&f, "0b5e55ed-0000-4000-8000-000000001197");
        let restarted = f.boot().await;
        assert_eq!(code(restarted.recover().await), "STORE_LOCK_TIMEOUT");
        assert_eq!(f.effects(), 0);
    });
}

#[test]
fn receipt_inspection_never_reconstructs_a_missing_marker_after_journal_rewind() {
    local(async {
        let f = fixture(MANUAL).await;
        let (dir, path) = (&f.first.people.dir, format!("runs/{}.jsonl", f.run));
        let before = dir.read(&path);
        let admitted = f.admit().await;
        dir.write(&path, &before);
        let refused = f
            .first
            .call(&f.observer, "continuations.get", &inspect(&admitted))
            .await;
        assert_eq!(code(refused), "RUN_STATE");
        assert_eq!(dir.read(&path), before);
        assert_eq!(f.answer().await, None);
        assert_eq!(f.effects(), 0);
    });
}

#[test]
fn rotated_continuation_control_and_answer_grants_cannot_replace_current_execution_launch_authority() {
    local(async {
        let f = fixture(MANUAL).await;
        let admitted = f.admit().await;
        f.first.people.revoke(&f.alice).await;
        let permissions = [Permission::RunsRead, Permission::RunsControl, Permission::InputsAnswer];
        let limited = f.first.people.issue(limited(&permissions)).await;
        let replayed = f.first.call(&limited, "runs.continue", &f.params).await.unwrap();
        assert_eq!(replayed["operationId"], admitted["operationId"]);
        assert_includes(&replayed, json!({ "state": "resolved", "replayed": true }));
        let blocked = f
            .first
            .call(&limited, "continuations.reconcile", &inspect(&admitted))
            .await;
        assert_includes(
            &blocked.unwrap(),
            json!({ "state": "blocked", "blockedReason": "authority-unavailable" }),
        );
        assert_eq!(f.effects(), 0);
    });
}
