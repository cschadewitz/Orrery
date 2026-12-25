//! From packages/engine/test/admission-retry.test.ts, admission-retry-expired.test.ts and
//! admission-retry-fresh-validation.test.ts: the parts about the registered claims themselves.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::{RegisteredRetryClaims, RetryClaimChecks};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Promise, Result, json};
use orrery_core::canonical_json;
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaimStore, RetryClaims, RetryContext, RetryFaults, RetryLookup, RetryOperation,
    RetryOperationKind, RetryOptions, RetryPhase, RetryResult, RetryScope,
};
use orrery_testkit::claims::{Acknowledge, MemoryRetryClaims, ScriptedOperation, binding};
use pretty_assertions::assert_eq;

struct Faults;

impl RetryFaults for Faults {
    fn conflict(&self) -> OrreryError {
        OrreryError::new(ErrorCode::RetryConflict, "Conflict")
    }
    fn limit(&self) -> OrreryError {
        OrreryError::new(ErrorCode::RetryLimit, "Limit")
    }
}

type Check = Box<dyn Fn(&Json) -> Result<()>>;

struct Caller {
    principal: &'static str,
    workspace: &'static str,
    check: Check,
}

#[async_trait(?Send)]
impl RetryAuthority for Caller {
    fn principal_id(&self) -> &str {
        self.principal
    }
    fn workspace_id(&self) -> &str {
        self.workspace
    }
    async fn authorize(&self, command: &Json) -> Result<()> {
        (self.check)(command)
    }
}

fn caller(
    principal: &'static str,
    workspace: &'static str,
    check: impl Fn(&Json) -> Result<()> + 'static,
) -> Rc<Caller> {
    Rc::new(Caller {
        principal,
        workspace,
        check: Box::new(check),
    })
}

fn alice() -> Rc<Caller> {
    caller("alice", "workspace", |_| Ok(()))
}

fn refusing(message: &'static str) -> Rc<Caller> {
    caller("alice", "workspace", move |_| {
        Err(OrreryError::new(ErrorCode::RunState, message))
    })
}

struct Fixture {
    store: Rc<MemoryRetryClaims>,
    claims: Rc<RegisteredRetryClaims>,
}

fn fixture_with(limit: Option<usize>) -> Fixture {
    let mut store = MemoryRetryClaims::new(Rc::new(Faults));
    store.limit = limit;
    let store = Rc::new(store);
    Fixture {
        claims: registry(&store),
        store,
    }
}

fn fixture() -> Fixture {
    fixture_with(None)
}

fn registry(store: &Rc<MemoryRetryClaims>) -> Rc<RegisteredRetryClaims> {
    Rc::new(RegisteredRetryClaims::new(store.clone(), Rc::new(Faults)))
}

#[derive(Default)]
struct Calls {
    prepared: RefCell<Vec<Json>>,
    recovered: Cell<usize>,
    validated: Cell<usize>,
}

fn admission_operation(kind: RetryOperationKind) -> (ScriptedOperation, Rc<Calls>) {
    let calls = Rc::new(Calls::default());
    let (prepared, recovered) = (calls.clone(), calls.clone());
    let operation = ScriptedOperation {
        kind,
        prepare: Box::new(move |command, context| {
            prepared.prepared.borrow_mut().push(command);
            Box::pin(async move {
                let id = format!("admission-{}", context.operation_id());
                context.bind(binding("admissionId", &id)).await?;
                admission(&*context).await
            })
        }),
        recover: Box::new(move |_, context| {
            recovered.recovered.set(recovered.recovered.get() + 1);
            Box::pin(async move { admission(&*context).await })
        }),
        validate: None,
    };
    (operation, calls)
}

async fn admission(context: &dyn RetryContext) -> Result<Json> {
    let bound = context.read_binding().await?.unwrap();
    Ok(json!({ "admissionId": bound["admissionId"] }))
}

fn keyed(key: &str) -> RetryOptions {
    RetryOptions {
        idempotency_key: Some(key.to_owned()),
    }
}

async fn local<T>(work: impl Future<Output = T>) -> T {
    tokio::task::LocalSet::new().run_until(work).await
}

fn code<T: std::fmt::Debug>(answer: Result<T>) -> ErrorCode {
    answer.unwrap_err().code().clone()
}

impl Fixture {
    async fn run(&self, op: &Rc<dyn RetryOperation>, command: Json, key: &str) -> Result<RetryResult<Json>> {
        self.run_as(op, command, key, alice()).await
    }

    async fn run_as(
        &self,
        op: &Rc<dyn RetryOperation>,
        command: Json,
        key: &str,
        authority: Rc<Caller>,
    ) -> Result<RetryResult<Json>> {
        self.claims.execute(op.clone(), command, keyed(key), authority).await
    }
}

fn replayed(first: &RetryResult<Json>) -> RetryResult<Json> {
    match first.clone() {
        RetryResult::Resolved {
            operation_id, result, ..
        } => RetryResult::Resolved {
            operation_id,
            replayed: true,
            result,
        },
        pending => panic!("{pending:?} is not resolved"),
    }
}

#[tokio::test]
async fn replays_equivalent_commands_and_isolates_principals_and_workspaces() {
    local(async {
        let f = fixture();
        let (op, calls) = admission_operation(RetryOperationKind::RunAdmit);
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let command = json!({ "value": "secret-input" });
        let first = f.run(&op, command.clone(), "same").await.unwrap();
        assert!(matches!(&first, RetryResult::Resolved { replayed: false, .. }));
        assert_eq!(f.run(&op, command.clone(), "same").await.unwrap(), replayed(&first));
        assert_eq!(calls.prepared.borrow().len(), 1);
        let changed = f.run(&op, json!({ "value": "changed" }), "same").await;
        assert_eq!(code(changed), ErrorCode::RetryConflict);
        let bob = caller("bob", "workspace", |_| Ok(()));
        assert_eq!(
            code(f.claims.inspect(first.operation_id(), &*bob).await),
            ErrorCode::RunState
        );
        assert_eq!(
            f.claims.inspect(first.operation_id(), &*alice()).await.unwrap(),
            replayed(&first)
        );
        let other = f.run_as(&op, command.clone(), "same", bob).await.unwrap();
        let elsewhere = caller("alice", "elsewhere", |_| Ok(()));
        let workspace = f.run_as(&op, command, "same", elsewhere).await.unwrap();
        assert_ne!(first.operation_id(), other.operation_id());
        assert_ne!(first.operation_id(), workspace.operation_id());
        assert_ne!(other.operation_id(), workspace.operation_id());
        assert_eq!(f.store.batch().await.unwrap().len(), 3);
    })
    .await;
}

#[tokio::test]
async fn uses_registered_identity_and_reauthorizes_replay_and_allows_replay_at_full_quota() {
    local(async {
        let f = fixture_with(Some(1));
        let (op, _) = admission_operation(RetryOperationKind::RunAdmit);
        let (same_kind, _) = admission_operation(RetryOperationKind::RunAdmit);
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let same_kind: Rc<dyn RetryOperation> = Rc::new(same_kind);
        let command = json!({ "value": "a" });
        assert_eq!(code(f.run(&same_kind, command.clone(), "k").await), ErrorCode::RunState);
        assert_eq!(
            code(f.claims.register(same_kind, None).map(|_| ())),
            ErrorCode::ConfigInvalid
        );
        let first = f.run(&op, command.clone(), "k").await.unwrap();
        assert_eq!(code(f.run(&op, command.clone(), "new").await), ErrorCode::RetryLimit);
        assert_eq!(f.run(&op, command.clone(), "k").await.unwrap(), replayed(&first));

        let id = first.operation_id();
        let revoked = refusing("revoked");
        let answers = [
            f.run_as(&op, command, "k", revoked.clone()).await,
            f.claims.inspect(id, &*revoked).await,
            f.claims.reconcile(id, revoked).await,
        ];
        for answer in answers {
            assert_eq!(answer.unwrap_err().message(), "revoked");
        }
    })
    .await;
}

#[tokio::test]
async fn bounds_the_key_and_the_command_before_claiming() {
    local(async {
        let f = fixture();
        let (op, _) = admission_operation(RetryOperationKind::RevisionSubmit);
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let mut deep = json!(1);
        for _ in 0..34 {
            deep = json!([deep]);
        }
        let refused = [
            (json!({ "value": "a" }), String::new()),
            (json!({ "value": "a" }), "é".repeat(65)),
            (json!({ "value": "a".repeat(256 * 1024) }), "k".into()),
            (json!({ "value": deep }), "k".into()),
            (json!({ "payload": "a".repeat(64 * 1024) }), "k".into()),
        ];
        for (command, key) in refused {
            assert_eq!(code(f.run(&op, command, &key).await), ErrorCode::WorkflowInputInvalid);
        }
        assert_eq!(f.store.batch().await.unwrap(), Vec::<String>::new());
        // Without a key the caller cannot repeat the command, so its size is its own affair.
        let large = json!({ "payload": "a".repeat(300 * 1024) });
        let unkeyed = f.claims.execute(op, large, RetryOptions::default(), alice()).await;
        assert!(unkeyed.unwrap().result().is_some());
    })
    .await;
}

#[tokio::test]
async fn returns_in_progress_for_a_live_owner_and_fences_escaped_contexts() {
    local(async {
        let f = fixture();
        let (waiting, release) = Promise::<()>::with_resolver();
        let (ready, bound) = Promise::<()>::with_resolver();
        let bound = Rc::new(bound);
        let escaped: Rc<RefCell<Option<Rc<dyn RetryContext>>>> = Rc::default();
        let (mut op, _) = admission_operation(RetryOperationKind::RunAdmit);
        op.prepare = Box::new({
            let escaped = escaped.clone();
            move |_, context| {
                escaped.replace(Some(context.clone()));
                let (waiting, bound) = (waiting.clone(), bound.clone());
                Box::pin(async move {
                    context.bind(binding("id", "fixed")).await?;
                    bound.resolve(());
                    waiting.await;
                    Ok(json!({ "admissionId": "fixed" }))
                })
            }
        });
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let command = json!({ "value": "x" });
        let first = Promise::spawn({
            let (claims, op, command) = (f.claims.clone(), op.clone(), command.clone());
            async move { claims.execute(op, command, keyed("k"), alice()).await }
        });
        ready.await;
        let second = f.run(&op, command, "k").await.unwrap();
        assert_eq!(second, RetryResult::in_progress(second.operation_id()));
        release.resolve(());
        assert_eq!(first.await.unwrap().operation_id(), second.operation_id());
        let context = escaped.take().unwrap();
        assert_eq!(code(context.bind(binding("id", "other")).await), ErrorCode::RunState);
        assert_eq!(code(context.read_binding().await), ErrorCode::RunState);
        assert_eq!(code(context.reauthorize().await), ErrorCode::RunState);
    })
    .await;
}

#[tokio::test]
async fn recovers_a_lost_acknowledgement_without_another_prepare() {
    for phase in [RetryPhase::Claimed, RetryPhase::Bound, RetryPhase::Accepted] {
        local(async {
            let f = fixture();
            let mut lost = false;
            let hook: Acknowledge = Box::new(move |record| {
                if !lost && record.phase == phase {
                    lost = true;
                    return Err(OrreryError::plain("lost acknowledgement"));
                }
                Ok(())
            });
            match phase {
                RetryPhase::Claimed => f.store.claimed.replace(Some(hook)),
                RetryPhase::Bound | RetryPhase::Accepted => f.store.written.replace(Some(hook)),
            };
            let command = json!({ "value": "a" });
            let (op, _) = admission_operation(RetryOperationKind::RunAdmit);
            let op = f.claims.register(Rc::new(op), None).unwrap();
            let first = f.run(&op, command.clone(), "same").await;
            assert_eq!(first.unwrap_err().message(), "lost acknowledgement");

            let restarted = Fixture {
                claims: registry(&f.store),
                store: f.store,
            };
            let (op, calls) = admission_operation(RetryOperationKind::RunAdmit);
            let op = restarted.claims.register(Rc::new(op), None).unwrap();
            let result = restarted.run(&op, command, "same").await.unwrap();
            assert_eq!(result.result().is_some(), phase != RetryPhase::Claimed);
            assert_eq!(calls.prepared.borrow().len(), 0);
            assert_eq!(calls.recovered.get(), usize::from(phase == RetryPhase::Bound));
        })
        .await;
    }
}

#[tokio::test]
async fn binds_once_and_claims_apart_without_a_key() {
    local(async {
        let f = fixture();
        let (mut op, _) = admission_operation(RetryOperationKind::RunAdmit);
        op.prepare = Box::new(|_, context| {
            Box::pin(async move {
                context.bind(binding("id", "one")).await?;
                context.bind(binding("id", "one")).await?;
                assert_eq!(code(context.bind(binding("id", "two")).await), ErrorCode::RetryConflict);
                Ok(json!({ "admissionId": "one" }))
            })
        });
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let command = json!({ "value": "x" });
            let claims = &f.claims;
            let result = claims.execute(op.clone(), command, RetryOptions::default(), alice());
            ids.push(result.await.unwrap().operation_id().to_owned());
        }
        assert_ne!(ids[0], ids[1]);
    })
    .await;
}

#[tokio::test]
async fn refuses_an_operation_that_never_bound() {
    local(async {
        let f = fixture();
        let (mut op, _) = admission_operation(RetryOperationKind::RunAdmit);
        op.prepare = Box::new(|_, _| Box::pin(async { Ok(Json::Null) }));
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let error = f.run(&op, json!({}), "k").await.unwrap_err();
        assert_eq!(
            error.message(),
            "Retry operation did not bind its admission before returning"
        );
    })
    .await;
}

fn scope(kind: RetryOperationKind) -> RetryScope {
    RetryScope {
        workspace_id: "workspace".into(),
        principal_id: "alice".into(),
        kind,
    }
}

// A compacted claim (#399).

#[tokio::test]
async fn answers_expired_on_every_path_after_the_callers_checks() {
    local(async {
        let f = fixture();
        let (mut op, calls) = admission_operation(RetryOperationKind::RunAdmit);
        let count = calls.clone();
        op.prepare = Box::new(move |command, context| {
            count.prepared.borrow_mut().push(command);
            Box::pin(async move {
                context.bind(binding("admissionId", "adm_1")).await?;
                Ok(json!({ "state": "accepted", "admissionId": "adm_1", "runId": "run_1" }))
            })
        });
        let kind = op.kind;
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let command = json!({ "workflowId": "review", "note": "first" });
        assert_eq!(f.claims.find(kind, "k", &*alice()).await.unwrap(), RetryLookup::Absent);
        let first = f.run(&op, command.clone(), "k").await.unwrap();
        let found = f.claims.find(kind, "k", &*alice()).await.unwrap();
        assert_eq!(found, RetryLookup::Found(replayed(&first)));
        let id = first.operation_id();
        f.store.compact(id);

        let seen: Rc<RefCell<Vec<Json>>> = Rc::default();
        let log = seen.clone();
        let watched = caller("alice", "workspace", move |command| {
            log.borrow_mut().push(command.clone());
            Ok(())
        });
        let answers = [
            f.run_as(&op, command.clone(), "k", watched.clone()).await.map(|_| ()),
            f.claims.find(kind, "k", &*watched).await.map(|_| ()),
            f.claims.inspect(id, &*watched).await.map(|_| ()),
            f.claims.reconcile(id, watched.clone()).await.map(|_| ()),
        ];
        for answer in answers {
            let error = answer.unwrap_err();
            assert_eq!(*error.code(), ErrorCode::RetryExpired);
            let details = json!({ "operationId": id, "admissionId": "adm_1", "runId": "run_1" });
            assert_eq!(error.details().cloned().map(Json::Object), Some(details));
        }
        assert_eq!(f.claims.operation_kind(id, "alice", "workspace").await.unwrap(), kind);
        // Authorized against what the tombstone kept.
        assert!(seen.borrow().contains(&json!({ "workflowId": "review" })));
        // A different command under the key still conflicts; nothing new was ever prepared.
        let other = f
            .run(&op, json!({ "workflowId": "review", "note": "other" }), "k")
            .await;
        assert_eq!(code(other), ErrorCode::RetryConflict);
        assert_eq!(calls.prepared.borrow().len(), 1);

        // Another principal is told nothing, and a refused grant keeps its own answer.
        let bob = caller("bob", "workspace", |_| Ok(()));
        assert_eq!(code(f.claims.inspect(id, &*bob).await), ErrorCode::RunState);
        assert_eq!(
            code(f.claims.operation_kind(id, "bob", "workspace").await),
            ErrorCode::RunState
        );
        let revoked = caller("alice", "workspace", |_| {
            Err(OrreryError::new(ErrorCode::WorkflowNotFound, "Forbidden"))
        });
        assert_eq!(code(f.claims.inspect(id, &*revoked).await), ErrorCode::WorkflowNotFound);
        assert_eq!(
            code(f.claims.find(kind, "k", &*revoked).await),
            ErrorCode::WorkflowNotFound
        );
    })
    .await;
}

// Validation of a fresh claim.

type Validator = Rc<RefCell<Box<dyn Fn(&Json) -> Result<()>>>>;

fn validated_operation(check: impl Fn(&Json) -> Result<()> + 'static) -> (ScriptedOperation, Rc<Calls>, Validator) {
    let (mut op, calls) = admission_operation(RetryOperationKind::RevisionSubmit);
    let validator: Validator = Rc::new(RefCell::new(Box::new(check)));
    let (current, count) = (validator.clone(), calls.clone());
    op.validate = Some(Box::new(move |command| {
        count.validated.set(count.validated.get() + 1);
        let answer = (current.borrow())(&command);
        Box::pin(async move { answer })
    }));
    (op, calls, validator)
}

#[tokio::test]
async fn an_invalid_fresh_command_does_not_consume_its_key() {
    local(async {
        let f = fixture();
        let (op, calls, _) = validated_operation(|command| match command["value"].as_str() {
            Some("invalid") => Err(OrreryError::new(ErrorCode::WorkflowInputInvalid, "Invalid fresh input")),
            _ => Ok(()),
        });
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let invalid = f.run(&op, json!({ "value": "invalid" }), "same-key").await;
        assert_eq!(code(invalid), ErrorCode::WorkflowInputInvalid);
        assert_eq!(f.store.batch().await.unwrap(), Vec::<String>::new());
        assert_eq!((calls.prepared.borrow().len(), calls.recovered.get()), (0, 0));
        let corrected = f.run(&op, json!({ "value": "corrected" }), "same-key").await.unwrap();
        assert!(matches!(&corrected, RetryResult::Resolved { replayed: false, .. }));
        assert_eq!((calls.validated.get(), calls.prepared.borrow().len()), (2, 1));
        assert_eq!(f.store.batch().await.unwrap(), [corrected.operation_id()]);
    })
    .await;
}

#[tokio::test]
async fn accepted_replay_and_conflict_do_not_rerun_fresh_validation() {
    local(async {
        let f = fixture();
        let (op, calls, validator) = validated_operation(|_| Ok(()));
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let first = f.run(&op, json!({ "value": "original" }), "same-key").await.unwrap();
        *validator.borrow_mut() = Box::new(|_| Err(OrreryError::new(ErrorCode::RunState, "Boundary has moved")));
        let again = f.run(&op, json!({ "value": "original" }), "same-key").await.unwrap();
        assert_eq!(again, replayed(&first));
        let changed = f.run(&op, json!({ "value": "changed" }), "same-key").await;
        assert_eq!(code(changed), ErrorCode::RetryConflict);
        assert_eq!((calls.validated.get(), calls.recovered.get()), (1, 0));
        assert_eq!(calls.prepared.borrow().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn an_existing_unbound_claim_stays_blocked() {
    local(async {
        let f = fixture();
        let (op, calls, _) = validated_operation(|_| panic!("an existing claim must bypass validation"));
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let input = json!({ "value": "original" });
        let canonical = canonical_json(&input).unwrap();
        let scope = scope(RetryOperationKind::RevisionSubmit);
        let claimed = f.store.claim(&scope, Some("same-key"), input.clone(), &canonical, None);
        let record = claimed.await.unwrap().record;
        let pending = RetryResult::in_progress(&record.operation_id);
        assert_eq!(f.run(&op, input, "same-key").await.unwrap(), pending);
        assert_eq!(
            f.claims.reconcile(&record.operation_id, alice()).await.unwrap(),
            pending
        );
        assert_eq!(f.store.read(&record.operation_id).await.unwrap(), Some(record));
        assert_eq!((calls.prepared.borrow().len(), calls.recovered.get()), (0, 0));
    })
    .await;
}

struct Watch {
    seen: Cell<usize>,
    revoked: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl RetryClaimChecks for Watch {
    async fn authorize_claim(&self, _: Json, _: Option<JsonObject>, _: bool) -> Result<()> {
        self.seen.set(self.seen.get() + 1);
        if self.revoked.get() {
            return Err(OrreryError::new(ErrorCode::RunState, "Authority revoked"));
        }
        Ok(())
    }
}

#[tokio::test]
async fn checks_authority_again_after_validation_before_publishing() {
    for registered in [false, true] {
        local(async {
            let f = fixture();
            let revoked = Rc::new(Cell::new(false));
            let flag = revoked.clone();
            let (op, calls, validator) = validated_operation(move |_| {
                flag.set(true);
                Ok(())
            });
            let watch = Rc::new(Watch {
                seen: Cell::new(0),
                revoked: revoked.clone(),
            });
            let checks = registered.then(|| watch.clone() as Rc<dyn RetryClaimChecks>);
            let op = f.claims.register(Rc::new(op), checks).unwrap();
            let asked = Rc::new(Cell::new(0));
            let authority = if registered {
                alice()
            } else {
                let (asked, revoked) = (asked.clone(), revoked.clone());
                caller("alice", "workspace", move |_| {
                    asked.set(asked.get() + 1);
                    if revoked.get() {
                        return Err(OrreryError::new(ErrorCode::RunState, "Authority revoked"));
                    }
                    Ok(())
                })
            };
            let command = json!({ "value": "original" });
            let error = f.run_as(&op, command.clone(), "same-key", authority).await.unwrap_err();
            assert_eq!(error.message(), "Authority revoked");
            assert_eq!((calls.validated.get(), calls.prepared.borrow().len()), (1, 0));
            assert_eq!(f.store.batch().await.unwrap(), Vec::<String>::new());
            assert_eq!(
                (asked.get(), watch.seen.get()),
                if registered { (0, 2) } else { (3, 0) }
            );
            revoked.set(false);
            *validator.borrow_mut() = Box::new(|_| Ok(()));
            let accepted = f.run(&op, command, "same-key").await.unwrap();
            assert!(matches!(accepted, RetryResult::Resolved { replayed: false, .. }));
        })
        .await;
    }
}

#[tokio::test]
async fn checks_authority_after_waiting_for_the_catalog_and_before_validating() {
    local(async {
        let f = fixture();
        let (waiting, release) = Promise::<()>::with_resolver();
        let (ready, entered) = Promise::<()>::with_resolver();
        let blocker = Promise::spawn({
            let store = f.store.clone();
            async move {
                let validate = Box::new(move || {
                    Box::pin(async move {
                        entered.resolve(());
                        waiting.await;
                        Ok(())
                    }) as _
                });
                let scope = scope(RetryOperationKind::RunAdmit);
                let claimed = store.claim(&scope, Some("blocker"), json!({}), "{}", Some(validate));
                claimed.await.unwrap().record.operation_id
            }
        });
        ready.await;
        let (op, calls, _) = validated_operation(|_| Ok(()));
        let op = f.claims.register(Rc::new(op), None).unwrap();
        let revoked = Rc::new(Cell::new(false));
        let flag = revoked.clone();
        let authority = caller("alice", "workspace", move |_| match flag.get() {
            true => Err(OrreryError::new(ErrorCode::RunState, "Authority revoked while waiting")),
            false => Ok(()),
        });
        let refused = Promise::spawn({
            let (claims, op) = (f.claims.clone(), op.clone());
            async move {
                claims
                    .execute(op, json!({ "value": "x" }), keyed("same-key"), authority)
                    .await
            }
        });
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!refused.is_settled());
        revoked.set(true);
        release.resolve(());
        let existing = blocker.await;
        assert_eq!(refused.await.unwrap_err().message(), "Authority revoked while waiting");
        assert_eq!((calls.validated.get(), calls.prepared.borrow().len()), (0, 0));
        assert_eq!(f.store.batch().await.unwrap(), [existing]);
    })
    .await;
}
