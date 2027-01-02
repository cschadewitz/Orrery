//! The engine and the models that `serve` makes over a workspace, inside the test: whose authority an
//! admitted run is driven under, and when its Request counts as done. From
//! request-submission-production.test.ts, serve-request-wiring.test.ts and revision-bootstrap.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::program::{ProgramOptions, ProgramService, SubmittedRequest};
use orrery_admission::revision::seam::{RevisionStep, RevisionStepRuntime};
use orrery_auth::EngineSource;
use orrery_auth::bootstrap::{AuthDirectory, bootstrap_local_owner, open_auth_directory};
use orrery_auth::credentials::IssueOptions;
use orrery_auth::errors::auth_invalid;
use orrery_auth::principal::PresetName;
use orrery_auth::{Authorizer, AuthorizerOptions};
use orrery_base::{ErrorCode, Json, LogLevel, OrreryError, Result, json};
use orrery_control::admission_retry::PrincipalAdmissionAuthority;
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::principals::LivePrincipal;
use orrery_control::request_submission::{PrincipalSubmissionAuthority, RequestSubmissionModel, ResumeAuthority};
use orrery_daemon::admissions::{admission_retries, request_submissions};
use orrery_daemon::bootstrap::{App, bootstrap_on};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::launch::Launch;
use orrery_daemon::models::execution_runtime;
use orrery_model::admission_retry::RetryOptions;
use orrery_model::submission::{
    DirectAdmissionCommand, DirectAdmissionResult, SubmissionResult, SubmissionService as _,
};
use orrery_model::{MutationActor, OrreryEventType, Request, RequestStatus, RunStatus, StepRun, SubmissionCommand};
use orrery_protocol::RuntimeActivityReason;
use orrery_protocol::handshake::HelloResultIdentity;
use orrery_run::live_input::{ExecutionResumeAuthority, ExecutionResumeOrigin};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_run::run_context::RunContext;
use orrery_store::{DocumentStore, VersionedDocumentStore, file_stores};
use orrery_testkit::{Lines, TempWorkspace, assert_includes, local, until};
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

const WORKSPACE_ID: &str = "00000000-0000-4000-8000-000000000001";
const ALPHA: &str = "id: alpha\nname: alpha\nversion: '1'\nstart: s\n\
                     nodes: {s: {type: start}, e: {type: end}}\nedges: [{from: s, to: e}]\n";

/// The Requests on disk, where a settled one is stored only once the test lets it.
struct Held {
    own: Rc<dyn DocumentStore<Request>>,
    hold: Cell<bool>,
    settling: Cell<bool>,
    release: Notify,
}

#[async_trait(?Send)]
impl DocumentStore<Request> for Held {
    fn versioned(&self) -> Option<Rc<dyn VersionedDocumentStore<Request>>> {
        self.own.versioned()
    }
    async fn get(&self, id: &str) -> Result<Option<Request>> {
        self.own.get(id).await
    }
    async fn put(&self, request: Request) -> Result<()> {
        if self.hold.get() && request.status == RequestStatus::Completed {
            self.settling.set(true);
            self.release.notified().await;
        }
        self.own.put(request).await
    }
    async fn put_many(&self, requests: Vec<Request>) -> Result<()> {
        self.own.put_many(requests).await
    }
    async fn delete(&self, id: &str) -> Result<()> {
        self.own.delete(id).await
    }
    async fn list(&self) -> Result<Vec<Request>> {
        self.own.list().await
    }
}

/// Who resumes a run: asked each time, and refusing with this when it is there.
struct Resumer {
    actor: MutationActor,
    asked: RefCell<Vec<ExecutionResumeOrigin>>,
    refusal: Cell<Option<&'static str>>,
}

#[async_trait(?Send)]
impl ExecutionResumeAuthority for Resumer {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, origin: &ExecutionResumeOrigin) -> Result<()> {
        self.asked.borrow_mut().push(origin.clone());
        match self.refusal.get() {
            Some(message) => Err(OrreryError::plain(message)),
            None => Ok(()),
        }
    }
}

/// Bootstrapped as `serve` does it, with the runtime that drives runs not made yet.
struct World {
    app: App,
    auth: AuthDirectory,
    requests: Rc<Held>,
    lines: Rc<Lines>,
    dir: TempWorkspace,
}

impl World {
    async fn new() -> World {
        let dir = TempWorkspace::new();
        dir.write("alpha.yaml", ALPHA);
        let config = json!({
            "workflows": ["*.yaml"],
            "templates": [],
            "program": { "workflow": "alpha", "itemWorkflow": "alpha" },
        });
        let loaded = LoadedConfig {
            config: parse_config(&config).unwrap(),
            config_dir: dir.path().to_str().unwrap().to_owned(),
            config_file: None,
        };
        let mut stores = file_stores(&loaded.store_dir(), None, None).unwrap();
        let requests = Rc::new(Held {
            own: stores.requests.clone(),
            hold: Cell::new(false),
            settling: Cell::new(false),
            release: Notify::new(),
        });
        stores.requests = requests.clone();
        let lines = Lines::new();
        let launch = Launch::default();
        let app = bootstrap_on(|| Ok(stores), &loaded, &launch, lines.clone()).await;
        World {
            app: app.unwrap(),
            auth: open_auth_directory(&dir.join("auth")).unwrap(),
            requests,
            lines,
            dir,
        }
    }

    /// `serve` makes it for a daemon whose callers sign in.
    fn runtime(&self) -> Rc<DaemonExecutionRuntime> {
        let identity = HelloResultIdentity {
            workspace_id: WORKSPACE_ID.to_owned(),
            instance_id: "test".to_owned(),
        };
        execution_runtime(&self.app, &self.auth, &identity).unwrap()
    }

    /// A credential of alice's, by its id.
    async fn issue(&self) -> String {
        let options = IssueOptions {
            principal: "alice".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        self.auth.credentials.issue(options).await.unwrap().credential.id
    }

    async fn revoke(&self, credential_id: &str) {
        assert!(self.auth.credentials.revoke(credential_id).await.unwrap());
    }

    fn principal(&self, credential_id: &str) -> LivePrincipal {
        let (credentials, id) = (self.auth.credentials.clone(), credential_id.to_owned());
        Rc::new(move || {
            let current = credentials.current(&id).map_err(|_| auth_invalid());
            Box::pin(async { current })
        })
    }

    fn authorizer(&self) -> Rc<Authorizer> {
        let engine = EngineSource::new(self.app.orchestrator.clone());
        Authorizer::new(AuthorizerOptions::new(engine, self.auth.ownership.clone()))
    }

    fn authority(&self, principal: &str, credential_id: &str) -> Rc<PrincipalSubmissionAuthority> {
        Rc::new(PrincipalSubmissionAuthority {
            workspace_id: WORKSPACE_ID.to_owned(),
            principal: self.principal(credential_id),
            authorizer: self.authorizer(),
            actor: actor(principal, credential_id),
        })
    }

    /// Submit without driving the run, as a daemon that ends right after does.
    async fn submit(&self, principal: &str, credential_id: &str) -> Result<SubmittedRequest> {
        let command = SubmissionCommand::new("one".to_owned(), String::new());
        let service = self.app.program.submissions().unwrap();
        let authority = self.authority(principal, credential_id);
        let accepted = service.submit(command, authority, None).await?;
        let SubmissionResult::Accepted {
            admission_id,
            request_id,
            run_id,
        } = accepted
        else {
            panic!("not accepted: {accepted:?}")
        };
        Ok(SubmittedRequest {
            request: self.request(&request_id).await,
            run_id,
            admission_id: Some(admission_id),
        })
    }

    async fn request(&self, id: &str) -> Request {
        self.requests.get(id).await.unwrap().expect("the Request")
    }

    async fn types(&self, run_id: &str) -> Vec<OrreryEventType> {
        let events = self.app.orchestrator.stores().events.read(run_id).await.unwrap();
        events.iter().map(|event| event.event_type()).collect()
    }
}

fn actor(principal: &str, credential_id: &str) -> MutationActor {
    MutationActor {
        credential_id: Some(credential_id.to_owned()),
        ..MutationActor::new(principal.to_owned())
    }
}

#[test]
fn the_engine_submits_nothing_without_an_authority_of_its_caller() {
    local(async {
        let w = World::new().await;
        let command = SubmissionCommand::new("one".to_owned(), String::new());
        let refused = w
            .app
            .program
            .submit(command, RetryOptions::default())
            .await
            .unwrap_err();
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        assert_eq!(w.app.orchestrator.list_runs().await.unwrap(), [""; 0]);
    });
}

#[test]
fn a_run_admitted_under_a_credential_that_is_revoked_since_never_starts() {
    local(async {
        let w = World::new().await;
        let _runtime = w.runtime();
        let alice = w.issue().await;
        let admitted = w.submit("alice", &alice).await.unwrap();
        w.revoke(&alice).await;
        let authority = w.authority("alice", &alice);
        let refused = w.app.program.run_submitted(&admitted, Some(authority)).await;
        assert_eq!(refused.unwrap_err().message(), auth_invalid().message());
        w.app.orchestrator.run(&admitted.run_id).await.unwrap_err();
        assert_eq!(w.types(&admitted.run_id).await, [OrreryEventType::RunCreated]);
    });
}

#[test]
fn a_rewound_ownership_file_keeps_an_admitted_run_from_starting_and_stays_as_it_is() {
    local(async {
        let w = World::new().await;
        let _runtime = w.runtime();
        let alice = w.issue().await;
        let admitted = w.submit("alice", &alice).await.unwrap();
        let before = "{\"version\":1,\"runs\":{}}";
        w.dir.write("auth/ownership.json", before);
        let refused = w.app.orchestrator.run(&admitted.run_id).await.unwrap_err();
        assert!(refused.is(ErrorCode::RunState), "{refused:?}");
        assert_eq!(w.dir.read("auth/ownership.json"), before);
        assert_eq!(w.types(&admitted.run_id).await, [OrreryEventType::RunCreated]);
    });
}

#[test]
fn a_rotated_owner_submits_anew_and_does_not_revive_what_the_old_credential_admitted() {
    const OWNER: &str = "local-owner";
    local(async {
        let w = World::new().await;
        let _runtime = w.runtime();
        let old = bootstrap_local_owner(&w.auth).await.unwrap();
        let admitted = w.submit(OWNER, &old).await.unwrap();
        let replacement = bootstrap_local_owner(&w.auth).await.unwrap();
        assert_ne!(replacement, old);
        let program = &w.app.program;
        let captured = program.run_submitted(&admitted, Some(w.authority(OWNER, &old)));
        captured.await.unwrap_err();
        assert_eq!(w.types(&admitted.run_id).await, [OrreryEventType::RunCreated]);

        let fresh = w.submit(OWNER, &replacement).await.unwrap();
        let ended = program.run_submitted(&fresh, Some(w.authority(OWNER, &replacement)));
        assert_eq!(ended.await.unwrap().run.status, RunStatus::Completed);
        w.revoke(&replacement).await;
        let refused = w.submit(OWNER, &replacement).await.unwrap_err();
        assert_eq!(refused.message(), auth_invalid().message());
    });
}

#[test]
fn a_directly_admitted_run_is_driven_under_the_runtime_that_only_serve_binds() {
    local(async {
        let w = World::new().await;
        assert!(w.app.orchestrator.admission_execution.get().is_none());
        let _runtime = w.runtime();
        let alice = w.issue().await;
        let authority = Rc::new(PrincipalAdmissionAuthority {
            workspace_id: WORKSPACE_ID.to_owned(),
            actor: actor("alice", &alice),
            principal: w.principal(&alice),
            authorizer: w.authorizer(),
        });
        let command = DirectAdmissionCommand {
            workflow_id: "alpha".to_owned(),
            ..DirectAdmissionCommand::default()
        };
        let direct = &w.app.direct_admissions;
        let admitted = direct.admit_run(&command, RetryOptions::default(), authority).await;
        let admitted = admitted.unwrap();
        let Some(DirectAdmissionResult::Accepted { run_id, .. }) = admitted.result() else {
            panic!("not admitted: {admitted:?}")
        };
        let ended = w.app.orchestrator.run(run_id).await.unwrap();
        assert_eq!(ended.run.status, RunStatus::Completed);
    });
}

/// `requests.reconcile` of alice, with this credential.
async fn reconcile(
    model: &RequestSubmissionModel,
    w: &World,
    admission_id: &str,
    credential_id: &str,
    authority: Option<Rc<Resumer>>,
) -> Result<SubmissionResult> {
    let resume: ResumeAuthority = authority.map(|authority| authority as _);
    let caller = w.authority("alice", credential_id);
    model.reconcile(admission_id, caller, resume).await
}

#[test]
fn a_renewed_request_runs_under_the_authority_that_renews_it_and_is_done_once_it_is_settled() {
    local(async {
        let w = World::new().await;
        let runtime = w.runtime();
        let model = request_submissions(&w.app, &runtime).unwrap();
        let original = w.issue().await;
        let admitted = w.submit("alice", &original).await.unwrap();
        let (admission_id, run_id) = (admitted.admission_id.clone().unwrap(), admitted.run_id.as_str());
        w.revoke(&original).await;
        let renewed = w.issue().await;

        let nobody = reconcile(&model, &w, &admission_id, &renewed, None).await.unwrap_err();
        let resume_required = json!({ "executionResumeRequired": true });
        assert_eq!(nobody.details().cloned().map(Json::from), Some(resume_required));
        let authority = Rc::new(Resumer {
            actor: actor("alice", &renewed),
            asked: RefCell::default(),
            refusal: Cell::new(Some("resume authority refused")),
        });
        let refused = reconcile(&model, &w, &admission_id, &renewed, Some(authority.clone())).await;
        assert_eq!(refused.unwrap_err().message(), "resume authority refused");
        assert_eq!(w.types(run_id).await, [OrreryEventType::RunCreated]);

        authority.refusal.set(None);
        authority.asked.take();
        w.requests.hold.set(true);
        let accepted = reconcile(&model, &w, &admission_id, &renewed, Some(authority.clone())).await;
        assert_includes(&accepted.unwrap(), json!({ "state": "accepted", "runId": run_id }));
        // Before anything is attached.
        assert_eq!(authority.asked.borrow().len(), 1);
        until(|| w.requests.settling.get()).await;
        let state = w.app.orchestrator.get_state(run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Completed);
        assert!(authority.asked.borrow().len() > 1);
        for origin in &*authority.asked.borrow() {
            assert_eq!(
                (origin.root_id.as_str(), origin.workflow_id.as_str()),
                (run_id, "alpha")
            );
            assert_eq!((&origin.actor, origin.request), (&actor("alice", &original), true));
        }
        // The run has ended and its Request is not stored yet: an updater still has to wait. The run
        // settles its Request as it ends (#2808), so its execution is still active too.
        orrery_testkit::settle().await;
        let active = [
            RuntimeActivityReason::Dispatch,
            RuntimeActivityReason::Renewal,
            RuntimeActivityReason::Execution,
        ];
        assert_eq!(runtime.activity().snapshot().active, active);
        assert_eq!(w.request(&admitted.request.id).await.status, RequestStatus::Decomposing);
        w.requests.release.notify_one();
        until(|| runtime.activity().snapshot().active.is_empty()).await;
        assert_eq!(w.request(&admitted.request.id).await.status, RequestStatus::Completed);
        assert_eq!(w.lines.at(LogLevel::Error), [""; 0]);
    });
}

#[test]
fn an_app_lets_its_engine_go_whether_or_not_it_was_closed() {
    local(async {
        for close in [false, true] {
            let w = World::new().await;
            assert!(w.app.orchestrator.request_run_finished.get().is_some());
            let engine = Rc::downgrade(&w.app.orchestrator);
            if close {
                w.app.close().await;
            }
            drop(w);
            orrery_testkit::settle().await;
            // The request settlement hook keeps neither the engine nor its stores and listeners (#2808).
            assert!(engine.upgrade().is_none(), "closed: {close}");
        }
    });
}

#[test]
fn an_engine_without_submissions_takes_no_requests_and_no_admissions() {
    local(async {
        let mut w = World::new().await;
        w.app.program = ProgramService::new(w.app.orchestrator.clone(), ProgramOptions::default()).unwrap();
        let runtime = w.runtime();
        assert!(request_submissions(&w.app, &runtime).is_none());
        assert!(admission_retries(&w.app, &runtime).is_none());
    });
}

/// Notes what the engine asks of it, in order.
#[derive(Default)]
struct Reservations(RefCell<Vec<String>>);

#[async_trait(?Send)]
impl RevisionStepRuntime for Reservations {
    async fn reserve_step(&self, _: &Rc<RunContext>, node_id: &str) -> Result<Option<String>> {
        self.0.borrow_mut().push(format!("reserve {node_id}"));
        Ok(None)
    }
    fn for_step(&self, _: &Rc<RunContext>, step: &StepRun) -> RevisionStep {
        self.0.borrow_mut().push(format!("step {}", step.node_id));
        RevisionStep::default()
    }
}

#[test]
fn every_step_is_reserved_for_a_correction_before_it_is_made() {
    local(async {
        let w = World::new().await;
        let revisions = Rc::new(Reservations::default());
        w.app.orchestrator.revision_runtime.set(Some(revisions.clone()));
        assert_eq!(*revisions.0.borrow(), [""; 0]);
        let options = StartRunOptions {
            workflow_id: Some("alpha".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = w.app.orchestrator.start_run(options, None).await.unwrap();
        let ended = w.app.orchestrator.run(&run_id).await.unwrap();
        assert_eq!(ended.run.status, RunStatus::Completed);
        assert_eq!(*revisions.0.borrow(), ["reserve s", "step s", "reserve e", "step e"]);
    });
}
