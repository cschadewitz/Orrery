//! #399 part 3: a compacted claim answers `RETRY_EXPIRED` through every path (replay, find, inspect,
//! reconcile), and only after the caller passes the same scope and grant checks a retained claim gets.
//! Nothing new is admitted under the key. From packages/engine/test/admission-retry-expired.test.ts;
//! its two cases of a default-workflow Request submission go through `RequestSubmissionService`.

#[path = "support/admission.rs"]
mod support;

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_model::admission_retry::{
    RetryClaims as _, RetryLookup, RetryOperation, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_testkit::claims::{ScriptedOperation, binding};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;
use support::*;

const RUN_ADMIT: RetryOperationKind = RetryOperationKind::RunAdmit;

struct Fixture {
    dir: TempWorkspace,
    claims: Claims,
    op: Rc<dyn RetryOperation>,
    prepared: Rc<Cell<usize>>,
}

fn fixture() -> Fixture {
    let dir = TempWorkspace::new();
    let options = ClaimOptions {
        faults: Faults::Retry,
        max_claims_per_principal: None,
        lock_timeout_ms: Some(2_000),
    };
    let claims = Claims::open(&dir, options);
    let prepared = Rc::<Cell<usize>>::default();
    let count = prepared.clone();
    let accepted = || json!({ "state": "accepted", "admissionId": "adm_1", "runId": "run_1" });
    let op = ScriptedOperation {
        kind: RUN_ADMIT,
        prepare: Box::new(move |_, context| {
            count.set(count.get() + 1);
            Box::pin(async move {
                context.bind(binding("admissionId", "adm_1")).await?;
                Ok(accepted())
            })
        }),
        recover: Box::new(move |_, _| Box::pin(async move { Ok(accepted()) })),
        validate: None,
    };
    let op = claims.register(Rc::new(op), None).unwrap();
    Fixture {
        dir,
        claims,
        op,
        prepared,
    }
}

impl Fixture {
    async fn run(&self, note: &str, caller: &Rc<Caller>) -> Result<RetryResult<Json>> {
        let command = json!({ "workflowId": "review", "note": note });
        let retry = RetryOptions::keyed("k");
        self.claims
            .execute(self.op.clone(), command, retry, caller.clone())
            .await
    }
}

#[test]
fn answers_retry_expired_on_every_path_after_the_callers_checks() {
    local(async {
        let f = fixture();
        let alice = Caller::alice();
        let none = f.claims.find(RUN_ADMIT, "k", &*alice).await.unwrap();
        assert_eq!(none, RetryLookup::Absent);
        let first = f.run("first", &alice).await.unwrap();
        assert_includes(&first, json!({ "state": "resolved", "replayed": false }));
        let found = f.claims.find(RUN_ADMIT, "k", &*alice).await.unwrap();
        assert_includes(&found, json!({ "state": "resolved", "replayed": true }));
        let id = first.operation_id();
        compact(&f.dir, &f.claims, id).await;

        let answers = [
            f.run("first", &alice).await.map(|_| ()),
            f.claims.find(RUN_ADMIT, "k", &*alice).await.map(|_| ()),
            f.claims.inspect(id, &*alice).await.map(|_| ()),
            f.claims.reconcile(id, alice.clone()).await.map(|_| ()),
        ];
        for answer in answers {
            let error = refused(answer, ErrorCode::RetryExpired);
            let details = json!({ "operationId": id, "admissionId": "adm_1", "runId": "run_1" });
            assert_eq!(error.details().cloned().map(Json::Object), Some(details));
        }
        let kind = f.claims.operation_kind(id, "alice", "workspace").await.unwrap();
        assert_eq!(kind, RUN_ADMIT);
        // Authorized against what the tombstone kept.
        assert!(alice.check.seen().contains(&json!({ "workflowId": "review" })));
        // A different command under the key still conflicts; nothing new was ever prepared.
        refused(f.run("other", &alice).await, ErrorCode::RetryConflict);
        assert_eq!(f.prepared.get(), 1);
    });
}

#[test]
fn tells_another_principal_nothing_and_keeps_a_refused_grants_own_answer() {
    local(async {
        let f = fixture();
        let first = f.run("first", &Caller::alice()).await.unwrap();
        let id = first.operation_id();
        compact(&f.dir, &f.claims, id).await;
        let bob = Caller::new("bob", "workspace");
        refused(f.claims.inspect(id, &*bob).await, ErrorCode::RunState);
        let kind = f.claims.operation_kind(id, "bob", "workspace").await;
        refused(kind, ErrorCode::RunState);
        let revoked = Caller::refused(OrreryError::new(ErrorCode::WorkflowNotFound, "Forbidden"));
        refused(f.claims.inspect(id, &*revoked).await, ErrorCode::WorkflowNotFound);
        let found = f.claims.find(RUN_ADMIT, "k", &*revoked).await;
        refused(found, ErrorCode::WorkflowNotFound);
    });
}
