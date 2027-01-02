//! `packages/daemon/test/request-submission-wiring.test.ts`: `requests.*` of a daemon, over the engine's own
//! admission and configuration generations.

use std::cell::Cell;
use std::rc::Rc;

use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::request_submission::{RequestSubmissionModel, RequestSubmissionOptions};
use orrery_plan::MemoryAdmissionStore;
use orrery_reads::ReadModel;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_server::start_daemon;
use orrery_store::memory_stores;
use orrery_testkit::until;
use pretty_assertions::assert_eq;

use crate::asking_agent::token_daemon;
use crate::harness::rpc;
use crate::security_harness::issue;
use crate::submission_fixture::Submissions;
use crate::support::{Client, run};

#[track_caller]
fn refused(answer: &Json, code: &str) {
    assert_eq!(answer["ok"], json!(false), "{answer}");
    assert_eq!(answer["error"]["code"], json!(code), "{answer}");
}

#[test]
fn wires_authenticated_http_and_socket_admission_denies_before_validation_and_preserves_direct_runs() {
    run(async {
        let f = Submissions::over(memory_stores(None), Rc::new(MemoryAdmissionStore::default())).await;
        let stores = f.orchestrator.stores();
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let owner = issue(&credentials, "owner", PresetName::Owner).await;
        let viewer = issue(&credentials, "viewer", PresetName::Viewer).await;
        let ownership = OwnershipStore::in_memory();
        let reads = Rc::new(ReadModel::new(f.orchestrator.clone(), None));
        let control = ControlModel::new(ControlModelOptions {
            orchestrator: f.orchestrator.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        });
        let executed = Rc::new(Cell::new(0));
        let executes = executed.clone();
        let model = RequestSubmissionModel::new(RequestSubmissionOptions {
            runtime_activity: None,
            orchestrator: None,
            service: f.service.clone(),
            retries: None,
            execute: Rc::new(move |_, _| {
                executes.set(executes.get() + 1);
                Box::pin(async { Ok(()) })
            }),
            check_resume_authority: None,
            execution_failed: Rc::new(|run_id, _| panic!("{run_id} was not executed")),
            should_dispatch: None,
        });
        let mut options = token_daemon(&f.orchestrator, &reads, control, &credentials, &ownership);
        options.sources.request_submissions = Some(Rc::new(model));
        options.sources.submission_workspace_id = Some("workspace-test".to_owned());
        let daemon = start_daemon(options).await.unwrap();
        let as_owner = async |method: &str, params: Json| {
            let answered = rpc(&daemon, Some(&owner.token), method, params).await;
            answered.json()
        };

        let nonsense = rpc(
            &daemon,
            Some(&viewer.token),
            "requests.submit",
            json!({ "nonsense": 1 }),
        )
        .await;
        refused(&nonsense.json(), "AUTH_FORBIDDEN");
        assert_eq!(f.admissions.records().list().await.unwrap(), []);
        let forged = json!({ "title": "Request", "body": "", "requestId": "forged" });
        refused(&as_owner("requests.submit", forged).await, "PROTOCOL_MESSAGE");
        let missing = json!({ "workflowId": "program", "requestId": "missing" });
        refused(&as_owner("runs.start", missing).await, "RUN_STATE");
        assert_eq!(f.orchestrator.list_runs().await.unwrap(), Vec::<String>::new());

        let command = json!({ "title": "Request", "body": "Task" });
        let first = as_owner("requests.submit", command.clone()).await;
        assert_eq!(first["ok"], json!(true), "{first}");
        let admitted = &first["result"];
        assert_eq!(admitted["state"], json!("accepted"), "{admitted}");
        let run_id = admitted["runId"].as_str().unwrap();
        assert_eq!(ownership.owner(run_id).unwrap().as_deref(), Some("owner"));
        let admission = json!({ "admissionId": admitted["admissionId"] });
        let inspected = as_owner("requests.admission", admission.clone()).await;
        assert_eq!(inspected["ok"], json!(true), "{inspected}");
        assert_eq!(inspected["result"], *admitted);

        let mut socket = Client::open_as(&daemon, &owner.token).await;
        let second = socket.call("requests.submit", command).await;
        assert_eq!(second["ok"], json!(true), "{second}");
        assert_eq!(second["result"]["state"], json!("accepted"), "{second}");
        until(|| executed.get() == 2).await;
        let direct = as_owner("runs.start", json!({ "workflowId": "program" })).await;
        assert_eq!(direct["ok"], json!(true), "{direct}");
        assert_eq!(stores.requests.list().await.unwrap().len(), 2);

        credentials.revoke(&owner.credential.id).await.unwrap();
        refused(&as_owner("requests.reconcile", admission).await, "AUTH_INVALID");
        drop(socket);
        daemon.close().await.unwrap();
    });
}
