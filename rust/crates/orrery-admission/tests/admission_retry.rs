//! The registered claims, from packages/engine/test/admission-retry.test.ts. Its two cases of a
//! retry-safe Request reservation go through `RequestSubmissionService`.

#[path = "support/admission.rs"]
mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, Promise, Result, json};
use orrery_core::canonical_json;
use orrery_js::json::{stringify, to_value};
use orrery_model::admission_retry::{
    RetryClaims as _, RetryContext, RetryOperation, RetryOperationKind, RetryOptions, RetryPhase, RetryResult,
};
use orrery_testkit::claims::{ScriptedOperation, binding};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;
use support::*;

struct Fixture {
    dir: TempWorkspace,
    claims: Claims,
}

fn fixture_with(limit: i64) -> Fixture {
    let dir = TempWorkspace::new();
    let claims = Claims::open(&dir, options(Some(limit), 30));
    Fixture { dir, claims }
}

fn fixture() -> Fixture {
    fixture_with(10_000)
}

fn options(max_claims_per_principal: Option<i64>, lock_timeout_ms: i64) -> ClaimOptions {
    ClaimOptions {
        faults: Faults::RunState,
        max_claims_per_principal,
        lock_timeout_ms: Some(lock_timeout_ms),
    }
}

#[derive(Default)]
struct Calls {
    prepared: Cell<usize>,
    recovered: Cell<usize>,
}

fn operation() -> (ScriptedOperation, Rc<Calls>) {
    let calls = Rc::new(Calls::default());
    let (prepared, recovered) = (calls.clone(), calls.clone());
    let operation = ScriptedOperation {
        kind: RetryOperationKind::RunAdmit,
        prepare: Box::new(move |_, context| {
            prepared.prepared.set(prepared.prepared.get() + 1);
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
    let bound = context.read_binding().await?.expect("a binding");
    Ok(json!({ "admissionId": bound["admissionId"] }))
}

impl Fixture {
    fn register(&self, operation: ScriptedOperation) -> Rc<dyn RetryOperation> {
        self.claims.register(Rc::new(operation), None).unwrap()
    }

    async fn run(&self, op: &Rc<dyn RetryOperation>, value: &str, key: &str) -> Result<RetryResult<Json>> {
        self.run_as(op, value, key, Caller::alice()).await
    }

    async fn run_as(
        &self,
        op: &Rc<dyn RetryOperation>,
        value: &str,
        key: &str,
        caller: Rc<Caller>,
    ) -> Result<RetryResult<Json>> {
        let command = json!({ "value": value });
        self.claims
            .execute(op.clone(), command, RetryOptions::keyed(key), caller)
            .await
    }
}

#[test]
fn replays_equivalent_commands_conflicts_without_effects_isolates_principals_and_workspaces() {
    local(async {
        let f = fixture();
        let (op, calls) = operation();
        let op = f.register(op);
        let first = f.run(&op, "secret-input", "same").await.unwrap();
        let replay = f.run(&op, "secret-input", "same").await.unwrap();
        assert_eq!(to_value(&replay), replayed(&to_value(&first)));
        assert_eq!(calls.prepared.get(), 1);
        let conflict = f.run(&op, "changed", "same").await.unwrap_err();
        assert_eq!(retry_reason(&conflict), Some("conflict"));
        let bob = Caller::new("bob", "workspace");
        refused(f.claims.inspect(first.operation_id(), &*bob).await, ErrorCode::RunState);
        let other = f.run_as(&op, "secret-input", "same", bob).await.unwrap();
        let elsewhere = Caller::new("alice", "elsewhere");
        let workspace = f.run_as(&op, "secret-input", "same", elsewhere).await.unwrap();
        assert_ne!(first.operation_id(), other.operation_id());
        assert_ne!(first.operation_id(), workspace.operation_id());
        assert_ne!(other.operation_id(), workspace.operation_id());
        let files = journal(&f.dir);
        let files = files.iter().filter(|name| name.ends_with(".json"));
        let texts: Vec<_> = files
            .map(|name| f.dir.read(&format!("admission-retries/{name}")))
            .collect();
        assert!(!texts.is_empty() && texts.iter().all(|text| !text.contains("secret-input")));
        assert_eq!(f.claims.batch().await.len(), 3);
    });
}

#[test]
fn uses_registered_identity_reauthorizes_replay_and_allows_replay_at_full_quota() {
    local(async {
        let f = fixture_with(1);
        let op = f.register(operation().0);
        let same_kind: Rc<dyn RetryOperation> = Rc::new(operation().0);
        refused(f.run(&same_kind, "a", "k").await, ErrorCode::RunState);
        let again = f.claims.register(same_kind, None);
        assert_eq!(again.map(|_| ()).unwrap_err().code(), &ErrorCode::ConfigInvalid);
        let first = f.run(&op, "a", "k").await.unwrap();
        let full = f.run(&op, "a", "new").await.unwrap_err();
        assert_eq!(retry_reason(&full), Some("limit"));
        let replay = f.run(&op, "a", "k").await.unwrap();
        assert_eq!(replay.operation_id(), first.operation_id());

        let id = first.operation_id();
        let revoked = Caller::refused(run_state("revoked"));
        let answers = [
            f.run_as(&op, "a", "k", revoked.clone()).await,
            f.claims.inspect(id, &*revoked).await,
            f.claims.reconcile(id, revoked).await,
        ];
        for answer in answers {
            assert_eq!(answer.unwrap_err().message(), "revoked");
        }
    });
}

/// What TypeScript must refuse here and JSON cannot hold (undefined, NaN, dates, holes, functions,
/// bigints) is no `Json` at all.
#[test]
fn bounds_key_bytes_and_json_depth_and_size_and_never_silently_coerces_values() {
    local(async {
        let f = fixture();
        let op = f.register(operation().0);
        for key in [String::new(), "é".repeat(65)] {
            refused(f.run(&op, "a", &key).await, ErrorCode::WorkflowInputInvalid);
        }
        let large = json!({ "token": "a".repeat(256 * 1024) });
        refused(canonical_json(&large), ErrorCode::WorkflowInputInvalid);
        let mut deep = json!(1);
        for _ in 0..34 {
            deep = json!([deep]);
        }
        refused(canonical_json(&deep), ErrorCode::WorkflowInputInvalid);
        let text = |value: Json| canonical_json(&value).unwrap();
        assert_eq!(
            text(json!({ "b": [2, 1], "a": "é" })),
            text(json!({ "a": "é", "b": [2, 1] }))
        );
        assert_ne!(text(json!({ "a": "\u{e9}" })), text(json!({ "a": "e\u{301}" })));
        for command in [large.clone(), json!({ "value": deep })] {
            let answer = f
                .claims
                .execute(op.clone(), command, RetryOptions::keyed("k"), Caller::alice());
            refused(answer.await, ErrorCode::WorkflowInputInvalid);
        }
        assert_eq!(f.claims.batch().await, Vec::<String>::new());
        // Without a key the caller cannot repeat the command, so its size is its own affair.
        let unkeyed = f
            .claims
            .execute(op, large, RetryOptions::default(), Caller::alice())
            .await;
        assert!(unkeyed.unwrap().result().is_some());
    });
}

#[test]
fn bounds_the_payload_of_a_revision() {
    local(async {
        let f = fixture();
        let (mut op, _) = operation();
        op.kind = RetryOperationKind::RevisionSubmit;
        let op = f.register(op);
        let command = json!({ "payload": "a".repeat(64 * 1024) });
        let answer = f
            .claims
            .execute(op, command, RetryOptions::keyed("k"), Caller::alice())
            .await;
        let error = refused(answer, ErrorCode::WorkflowInputInvalid);
        assert_eq!(error.message(), "Revision payload exceeds 64 KiB");
        assert_eq!(f.claims.batch().await, Vec::<String>::new());
    });
}

#[test]
fn returns_bounded_in_progress_for_a_live_owner_and_fences_escaped_contexts() {
    local(async {
        let f = fixture();
        let (waiting, release) = Promise::<()>::with_resolver();
        let (ready, bound) = Promise::<()>::with_resolver();
        let bound = Rc::new(bound);
        let escaped: Rc<RefCell<Option<Rc<dyn RetryContext>>>> = Rc::default();
        let (mut op, _) = operation();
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
        let op = f.register(op);
        let first = Promise::spawn({
            let (claims, op) = (f.claims.claims.clone(), op.clone());
            async move {
                let command = json!({ "value": "x" });
                claims
                    .execute(op, command, RetryOptions::keyed("k"), Caller::alice())
                    .await
            }
        });
        ready.await;
        let second = f.run(&op, "x", "k").await.unwrap();
        assert_eq!(second, RetryResult::in_progress(second.operation_id()));
        release.resolve(());
        assert_eq!(first.await.unwrap().operation_id(), second.operation_id());
        let context = escaped.take().unwrap();
        refused(context.bind(binding("id", "other")).await, ErrorCode::RunState);
        refused(context.read_binding().await, ErrorCode::RunState);
        refused(context.reauthorize().await, ErrorCode::RunState);
    });
}

#[test]
fn recovers_a_lost_acknowledgement_without_another_prepare() {
    for phase in [RetryPhase::Claimed, RetryPhase::Bound, RetryPhase::Accepted] {
        local(async {
            let f = fixture();
            let lost = move |call: &Call| match phase {
                RetryPhase::Claimed => *call == Call::Claim,
                RetryPhase::Bound | RetryPhase::Accepted => *call == Call::WriteClaim(phase),
            };
            f.claims.tap.after(failing_once(lost, "lost acknowledgement"));
            let first = f.run(&f.register(operation().0), "a", "same").await;
            assert_eq!(first.unwrap_err().message(), "lost acknowledgement");

            let restarted = Fixture {
                claims: Claims::open(&f.dir, options(None, 30)),
                dir: f.dir,
            };
            let (op, calls) = operation();
            let result = restarted.run(&restarted.register(op), "a", "same").await.unwrap();
            assert_eq!(result.result().is_some(), phase != RetryPhase::Claimed);
            assert_eq!(calls.prepared.get(), 0);
            assert_eq!(calls.recovered.get(), usize::from(phase == RetryPhase::Bound));
        });
    }
}

#[test]
fn bind_is_a_write_once_cas_and_omitted_keys_create_separate_journals() {
    local(async {
        let f = fixture();
        let (mut op, _) = operation();
        op.prepare = Box::new(|_, context| {
            Box::pin(async move {
                context.bind(binding("id", "one")).await?;
                context.bind(binding("id", "one")).await?;
                let conflict = context.bind(binding("id", "two")).await.unwrap_err();
                assert_eq!(retry_reason(&conflict), Some("conflict"));
                Ok(json!({ "admissionId": "one" }))
            })
        });
        let op = f.register(op);
        let mut ids = Vec::new();
        for _ in 0..2 {
            let command = json!({ "value": "x" });
            let claims = &f.claims;
            let result = claims.execute(op.clone(), command, RetryOptions::default(), Caller::alice());
            ids.push(result.await.unwrap().operation_id().to_owned());
        }
        assert_ne!(ids[0], ids[1]);
    });
}

#[test]
fn refuses_an_operation_that_never_bound() {
    local(async {
        let f = fixture();
        let (mut op, _) = operation();
        op.prepare = Box::new(|_, _| Box::pin(async { Ok(Json::Null) }));
        let error = f.run(&f.register(op), "a", "k").await.unwrap_err();
        assert_eq!(
            error.message(),
            "Retry operation did not bind its admission before returning"
        );
    });
}

/// The other process of the next test: it claims the key `key` and runs its operation, which records
/// one line for each `prepare`. With `crash` it dies right after that, so that the next process finds
/// a bound operation whose owner is gone.
#[test]
fn another_process_claims_a_key() {
    let Some((part, parent)) = part() else { return };
    local(async {
        let dir = text(&part, "/dir").to_owned();
        let claims = Claims::in_directory(&dir, options(None, 2_000));
        let effects = format!("{dir}/effects");
        let crash = part["crash"] == true;
        let operation = ScriptedOperation {
            kind: RetryOperationKind::RunAdmit,
            prepare: Box::new(move |_, context| {
                let effects = effects.clone();
                Box::pin(async move {
                    let id = context.operation_id().to_owned();
                    context.bind(binding("id", &id)).await?;
                    append_line(&effects, &id);
                    if crash {
                        std::process::exit(17);
                    }
                    Ok(json!({ "id": id }))
                })
            }),
            recover: Box::new(|_, context| {
                Box::pin(async move { Ok(json!({ "id": context.read_binding().await?.unwrap()["id"] })) })
            }),
            validate: None,
        };
        let op = claims.register(Rc::new(operation), None).unwrap();
        let command = json!({ "value": "same" });
        let result = claims.execute(op, command, RetryOptions::keyed("key"), Caller::alice());
        parent.tell("result", to_value(&result.await.unwrap()));
    });
}

#[test]
fn separate_processes_racing_a_key_recover_one_bound_operation_after_owner_death() {
    local(async {
        let f = fixture();
        let start = |crash: bool| {
            let part = json!({ "dir": path_of(&f.dir), "crash": crash });
            Worker::start("another_process_claims_a_key", part)
        };
        assert_eq!(start(true).closed().await.code(), Some(17));
        let (mut one, mut two) = (start(false), start(false));
        let (first, second) = tokio::join!(one.wait("result"), two.wait("result"));
        assert_eq!(first["state"], "resolved", "{first}");
        assert_eq!(stringify(&first), stringify(&second));
        let ended = tokio::join!(one.closed(), two.closed());
        assert!(ended.0.success() && ended.1.success());
        assert_eq!(f.dir.read("effects").trim().split('\n').count(), 1);
    });
}
