//! ProgramService over an admission, and without one. From
//! packages/engine/test/request-submission.test.ts and program-settlement.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_admission::program::{ProgramOptions, ProgramService};
use orrery_base::{ErrorCode, json};
use orrery_model::admission_retry::RetryOptions;
use orrery_model::submission::SubmissionService as _;
use orrery_model::{OrreryEventType, RequestStatus};
use orrery_plan::{AdmissionState, AdmissionStore as _};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::faults::When;
use crate::fixture::*;

#[test]
fn the_configured_wrapper_uses_the_same_admission_and_settles_execution() {
    local(async {
        let f = Fixture::new().await;
        let program = f.program();
        let result = program.submit_and_run(command(json!({}))).await.unwrap();
        assert_eq!(result.request.status, RequestStatus::Completed);
        let submissions = program.submissions().unwrap();
        let listed = submissions.list(f.authority.clone()).await.unwrap();
        let [admission] = &listed[..] else {
            panic!("one admission: {listed:?}");
        };
        let (_, request_id, run_id) = accepted(admission);
        assert_eq!((request_id, run_id), (result.request.id, result.state.run.id));
    });
}

#[test]
fn rechecks_authority_after_acceptance_before_execution() {
    local(async {
        for split in [false, true] {
            let f = Fixture::new().await;
            let program = f.program();
            let authority = f.authority.clone();
            f.admissions.documents.fail_put(move |record, when| {
                if when == When::After && record.state == AdmissionState::Accepted {
                    authority.refuse("revoked after acceptance");
                }
                false
            });
            let error = if split {
                let admitted = program
                    .submit(command(json!({})), RetryOptions::default())
                    .await
                    .unwrap();
                program.run_submitted(&admitted, None).await.unwrap_err()
            } else {
                program.submit_and_run(command(json!({}))).await.unwrap_err()
            };
            assert_eq!(error.message(), "revoked after acceptance");
            assert_eq!(f.engine.driven.get(), 0);
            let record = f.admissions.records().list().await.unwrap().remove(0);
            assert_eq!(record.state, AdmissionState::Accepted);
            let events = f.stores.events.read(&record.run_id.unwrap()).await.unwrap();
            let types: Vec<OrreryEventType> = events.iter().map(|event| event.event_type()).collect();
            assert_eq!(types, [OrreryEventType::RunCreated]);
        }
    });
}

#[test]
fn without_a_submission_provider_it_starts_the_run_itself() {
    local(async {
        let f = Fixture::new().await;
        let options = ProgramOptions {
            item_workflow_id: Some("item".to_owned()),
            ..ProgramOptions::default()
        };
        let program = ProgramService::new(f.engine.clone(), options).unwrap();
        let settled = Rc::new(RefCell::new(Vec::new()));
        let heard = settled.clone();
        program.set_on_settled(Some(Rc::new(move |request| {
            heard.borrow_mut().push(request.id.clone())
        })));

        let guarded = command(json!({ "expectedConfigGeneration": "g" }));
        let error = program.submit(guarded, RetryOptions::default()).await.unwrap_err();
        assert_eq!(*error.code(), ErrorCode::NotSupported);
        let invalid = command(json!({ "title": "" }));
        let error = program.submit(invalid, RetryOptions::default()).await.unwrap_err();
        assert_eq!(error.message(), "invalid Request submission");
        // An admission error must not leave an orphaned Request.
        let missing = command(json!({ "workflowId": "missing" }));
        program.submit(missing, RetryOptions::default()).await.unwrap_err();
        f.assert_untouched().await;

        let submitted = command(json!({ "vars": { "extra": 1 } }));
        let admitted = program.submit(submitted, RetryOptions::default()).await.unwrap();
        assert_eq!(admitted.admission_id, None);
        let state = f.engine.get_state(&admitted.run_id).await.unwrap();
        let names: Vec<&str> = state.run.vars.keys().map(String::as_str).collect();
        assert_eq!(names, ["itemWorkflow", "extra", "request"]);
        let stored = f.stores.requests.get(&admitted.request.id).await.unwrap();
        assert_eq!(stored.as_ref(), Some(&admitted.request));
        assert_eq!(admitted.request.program_run_id.as_ref(), Some(&admitted.run_id));

        // A live run leaves its Request as it is.
        assert_eq!(program.settle(&state).await.unwrap(), stored);
        let ended = program.resume(&admitted.run_id).await.unwrap();
        let request = f.stores.requests.get(&admitted.request.id).await.unwrap().unwrap();
        assert_eq!(request.status, RequestStatus::Completed);
        assert_eq!(*settled.borrow(), std::slice::from_ref(&request.id));
        assert_eq!(program.settle(&ended).await.unwrap().unwrap().id, request.id);
    });
}
