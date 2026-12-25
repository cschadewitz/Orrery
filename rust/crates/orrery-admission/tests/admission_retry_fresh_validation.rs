//! What is checked before a key is claimed, from
//! packages/engine/test/admission-retry-fresh-validation.test.ts. The admission cases are the direct
//! ones; the same cases for a Request go through `RequestSubmissionService`.

#[path = "support/admission.rs"]
mod support;

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_core::canonical_json;
use orrery_js::json::to_value;
use orrery_model::admission_retry::{
    RetryClaimStore as _, RetryClaims as _, RetryOperation, RetryOperationKind, RetryOptions, RetryPhase, RetryResult,
    RetryScope,
};
use orrery_model::submission::DirectAdmissionCommand;
use orrery_testkit::claims::{ScriptedOperation, binding};
use orrery_testkit::{TempWorkspace, assert_includes, local, until};
use pretty_assertions::assert_eq;
use support::*;

// The registered claims themselves.

struct Fixture {
    dir: TempWorkspace,
    claims: Claims,
    prepared: Rc<Check>,
    recovered: Rc<Check>,
    validated: Rc<Check>,
}

fn fixture() -> Fixture {
    let dir = TempWorkspace::new();
    let options = ClaimOptions {
        faults: Faults::Retry,
        max_claims_per_principal: None,
        lock_timeout_ms: Some(2_000),
    };
    Fixture {
        claims: Claims::open(&dir, options),
        dir,
        prepared: Rc::default(),
        recovered: Rc::default(),
        validated: Rc::default(),
    }
}

fn original(value: &str) -> Json {
    json!({ "value": value, "payload": { "note": "original note" } })
}

fn stale() -> OrreryError {
    run_state("Authority revoked")
}

impl Fixture {
    /// `revision.submit`, which validates a fresh command with `self.validated`.
    fn register(&self, checks: Option<Checks>) -> Rc<dyn RetryOperation> {
        let (prepared, recovered, validated) = (self.prepared.clone(), self.recovered.clone(), self.validated.clone());
        let operation = ScriptedOperation {
            kind: RetryOperationKind::RevisionSubmit,
            prepare: Box::new(move |command, context| {
                let asked = prepared.ask(command.clone());
                Box::pin(async move {
                    asked?;
                    context.bind(binding("revisionId", "revision")).await?;
                    Ok(json!({ "value": command["value"], "note": command["payload"]["note"] }))
                })
            }),
            recover: Box::new(move |command, _| {
                let asked = recovered.ask(command);
                Box::pin(async move { asked.map(|()| json!({ "note": "recovered" })) })
            }),
            validate: Some(Box::new(move |command| {
                let asked = validated.ask(command);
                Box::pin(async move { asked })
            })),
        };
        let checks = checks.map(|checks| Rc::new(checks) as _);
        self.claims.register(Rc::new(operation), checks).unwrap()
    }

    async fn run(&self, op: &Rc<dyn RetryOperation>, value: &str, caller: &Rc<Caller>) -> Result<RetryResult<Json>> {
        let retry = RetryOptions::keyed("same-key");
        self.claims
            .execute(op.clone(), original(value), retry, caller.clone())
            .await
    }

    fn handled(&self) -> (usize, usize, usize) {
        (self.validated.calls(), self.prepared.calls(), self.recovered.calls())
    }
}

fn scope(kind: RetryOperationKind) -> RetryScope {
    RetryScope {
        workspace_id: "workspace".into(),
        principal_id: "alice".into(),
        kind,
    }
}

#[test]
fn rejects_fresh_invalid_input_without_consuming_its_key_then_accepts_corrected_input() {
    local(async {
        let f = fixture();
        f.validated.answer(|command| match command["value"].as_str() {
            Some("invalid") => Err(OrreryError::new(ErrorCode::WorkflowInputInvalid, "Invalid fresh input")),
            _ => Ok(()),
        });
        let (op, alice) = (f.register(None), Caller::alice());
        refused(f.run(&op, "invalid", &alice).await, ErrorCode::WorkflowInputInvalid);
        assert_eq!(journal(&f.dir), Vec::<String>::new());
        assert_eq!(f.claims.batch().await, Vec::<String>::new());
        assert_eq!(f.handled(), (1, 0, 0));
        let corrected = f.run(&op, "corrected", &alice).await.unwrap();
        let expected = json!({ "state": "resolved", "replayed": false, "result": { "value": "corrected" } });
        assert_includes(&corrected, expected);
        assert_eq!(f.handled(), (2, 1, 0));
        assert_eq!(f.claims.batch().await, [corrected.operation_id()]);
    });
}

#[test]
fn preserves_accepted_replay_and_conflict_semantics_without_rerunning_fresh_validation() {
    local(async {
        let f = fixture();
        let (op, alice) = (f.register(None), Caller::alice());
        let first = f.run(&op, "original", &alice).await.unwrap();
        f.validated.refuse(run_state("Boundary has moved"));
        let again = f.run(&op, "original", &alice).await.unwrap();
        assert_eq!(to_value(&again), replayed(&to_value(&first)));
        refused(f.run(&op, "changed", &alice).await, ErrorCode::RetryConflict);
        assert_eq!(f.handled(), (1, 1, 0));
    });
}

#[test]
fn leaves_existing_unbound_claims_blocked_and_never_validates_rebinds_or_autoreplays_them() {
    local(async {
        let f = fixture();
        f.validated
            .refuse(OrreryError::plain("Existing unbound claim must bypass validation"));
        let (op, alice) = (f.register(None), Caller::alice());
        let input = original("original");
        let canonical = canonical_json(&input).unwrap();
        let scope = scope(RetryOperationKind::RevisionSubmit);
        let claimed = f.claims.store.claim(&scope, Some("same-key"), input, &canonical, None);
        let record = claimed.await.unwrap().record;
        let pending = RetryResult::in_progress(&record.operation_id);
        assert_eq!(f.run(&op, "original", &alice).await.unwrap(), pending);
        let reconciled = f.claims.reconcile(&record.operation_id, alice).await.unwrap();
        assert_eq!(reconciled, pending);
        assert_eq!(f.claims.record(&record.operation_id).await, record);
        assert_eq!(f.handled(), (0, 0, 0));
    });
}

/// Every callback is given a value of its own, so no change to it can reach the sealed intent. What
/// each is given is the intent itself.
#[test]
fn isolates_fresh_validation_and_its_authority_checks_from_the_sealed_canonical_intent() {
    local(async {
        let f = fixture();
        let checks = Checks::default();
        let op = f.register(Some(checks.clone()));
        let input = original("original");
        let result = f.run(&op, "original", &Caller::alice()).await.unwrap();
        let expected = json!({ "state": "resolved", "result": { "value": "original", "note": "original note" } });
        assert_includes(&result, expected);
        assert_eq!(f.validated.seen(), std::slice::from_ref(&input));
        assert_eq!(f.prepared.seen(), std::slice::from_ref(&input));
        assert!(checks.authorize.seen().iter().all(|command| *command == input));
        let record = f.claims.record(result.operation_id()).await;
        assert_eq!(record.canonical, canonical_json(&input).unwrap());
        assert_eq!(record.command, input);
    });
}

#[test]
fn checks_caller_and_registered_authority_again_after_validation_before_publishing() {
    for registered in [false, true] {
        local(async {
            let f = fixture();
            let (checks, caller) = (Checks::default(), Caller::alice());
            let authorize = match registered {
                true => checks.authorize.clone(),
                false => caller.check.clone(),
            };
            let revoked = authorize.clone();
            f.validated.answer(move |_| {
                revoked.refuse(stale());
                Ok(())
            });
            let op = f.register(registered.then(|| checks.clone()));
            let error = f.run(&op, "original", &caller).await.unwrap_err();
            assert_eq!(error.message(), "Authority revoked");
            assert_eq!(f.handled(), (1, 0, 0));
            assert_eq!(f.claims.batch().await, Vec::<String>::new());
            assert_eq!(authorize.calls(), if registered { 2 } else { 3 });
            authorize.allow();
            f.validated.answer(|_| Ok(()));
            let accepted = f.run(&op, "original", &caller).await.unwrap();
            assert_includes(&accepted, json!({ "state": "resolved", "replayed": false }));
        });
    }
}

#[test]
fn checks_authority_after_waiting_for_the_catalog_mutex_and_before_calling_the_validator() {
    local(async {
        let f = fixture();
        let (waiting, release) = Promise::<()>::with_resolver();
        let (ready, entered) = Promise::<()>::with_resolver();
        let blocker = Promise::spawn({
            let store = f.claims.store.clone();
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
        let op = f.register(None);
        let caller = Caller::alice();
        let refusal = Promise::spawn({
            let (claims, caller) = (f.claims.claims.clone(), caller.clone());
            async move {
                let retry = RetryOptions::keyed("same-key");
                claims.execute(op, original("original"), retry, caller).await
            }
        });
        until(|| f.claims.tap.times(&Call::Claim) == 2).await;
        caller.check.refuse(run_state("Authority revoked while waiting"));
        release.resolve(());
        let existing = blocker.await;
        assert_eq!(refusal.await.unwrap_err().message(), "Authority revoked while waiting");
        assert_eq!(f.handled(), (0, 0, 0));
        assert_eq!(f.claims.batch().await, [existing]);
    });
}

// A fresh direct admission.

async fn admission() -> World {
    World::new(Setup {
        on_disk: true,
        strict_inputs: true,
        faults: Some(Faults::Retry),
        lock_timeout_ms: Some(2_000),
        ..Setup::default()
    })
    .await
}

async fn submit(f: &World, command: &DirectAdmissionCommand) -> Result<Json> {
    f.admit(command, "same-intent").await
}

fn is_accepted(answer: &Json) {
    assert_includes(
        answer,
        json!({ "state": "resolved", "result": { "state": "accepted" } }),
    );
}

async fn assert_no_admission(f: &World) {
    // Also proves a rejected validator releases the catalog mutex and leaves no journal or key pointer.
    assert_eq!(journal(&f.dir), Vec::<String>::new());
    assert_eq!(f.service.claims.batch().await, Vec::<String>::new());
    assert_eq!(f.stores().requests.list().await.unwrap(), []);
    assert_eq!(f.runs().await, Vec::<String>::new());
    assert_eq!(f.tap.count(Call::mutates), 0);
    // The existing shared store may initialize its lookup salt, never a sealed claim or launch material.
    let salt = Call::PutGeneration("admission-retry-lookup".to_owned());
    assert_eq!(f.tap.count(|call| call.writes_generation() && *call != salt), 0);
}

#[test]
fn refuses_a_stale_config_a_stale_workflow_and_invalid_input_before_publication_then_admits_the_corrected_key_once() {
    let unknown = json!({ "unknown": "invalid" }).as_object().cloned();
    let refusals = [
        (
            DirectAdmissionCommand {
                expected_config_generation: Some("stale-generation".to_owned()),
                ..command()
            },
            ErrorCode::ConfigStale,
        ),
        (
            DirectAdmissionCommand {
                expected_workflow_revision: Some("stale-revision".to_owned()),
                ..command()
            },
            ErrorCode::WorkflowInvalid,
        ),
        (
            DirectAdmissionCommand {
                vars: unknown,
                ..command()
            },
            ErrorCode::WorkflowInputInvalid,
        ),
    ];
    for (patched, code) in refusals {
        local(async {
            let f = admission().await;
            refused(submit(&f, &patched).await, code);
            assert_no_admission(&f).await;
            let first = submit(&f, &command()).await.unwrap();
            is_accepted(&first);
            assert_eq!(first["replayed"], false);
            assert_eq!(submit(&f, &command()).await.unwrap(), replayed(&first));
            assert_eq!(f.service.claims.batch().await, [text(&first, "/operationId")]);
            assert_eq!(f.runs().await.len(), 1);
            assert_eq!(f.stores().requests.list().await.unwrap(), []);
            assert_eq!((f.starts(), f.tap.times(&Call::Run)), (1, 0));
        });
    }
}

#[test]
fn refuses_unsupported_providers_without_consuming_the_key() {
    local(async {
        let f = admission().await;
        f.launches.unsupported_once.set(true);
        refused(submit(&f, &command()).await, ErrorCode::NotSupported);
        assert_no_admission(&f).await;
        is_accepted(&submit(&f, &command()).await.unwrap());
        assert_eq!(f.runs().await.len(), 1);
    });
}

#[test]
fn rechecks_revoked_authority_after_fresh_validation_before_publishing() {
    local(async {
        let f = admission().await;
        let check = f.owner.check.clone();
        f.tap.after(hook(move |call| {
            if *call == Call::ValidateLaunch {
                check.refuse(stale());
            }
            Ok(())
        }));
        let error = submit(&f, &command()).await.unwrap_err();
        assert_eq!(error.message(), "Authority revoked");
        assert_no_admission(&f).await;
        f.tap.restore();
        f.owner.check.allow();
        is_accepted(&submit(&f, &command()).await.unwrap());
        assert_eq!(f.runs().await.len(), 1);
    });
}

#[test]
fn replays_accepted_intent_and_rejects_changed_commands_after_the_current_generation_moves() {
    local(async {
        let f = admission().await;
        let generation = f.generations().current().snapshot.clone();
        let pinned = DirectAdmissionCommand {
            expected_config_generation: Some(generation.id.clone()),
            ..command()
        };
        let first = submit(&f, &pinned).await.unwrap();
        is_accepted(&first);
        let config = to_value(&generation.config);
        let unchanged = || Box::pin(async { Ok(()) }) as _;
        let applied = f
            .generations()
            .apply(Some(&config), "new-config-revision", &generation.id, false, &unchanged);
        assert_includes(&applied.await.unwrap(), json!({ "outcome": "applied" }));
        assert_ne!(f.generations().current().snapshot.id, generation.id);
        f.tap.clear();
        assert_eq!(submit(&f, &pinned).await.unwrap(), replayed(&first));
        let changed = DirectAdmissionCommand {
            vars: json!({ "token": "changed" }).as_object().cloned(),
            ..pinned
        };
        refused(submit(&f, &changed).await, ErrorCode::RetryConflict);
        assert_eq!(f.tap.times(&Call::Capture), 0);
        f.assert_no_writes();
        assert_eq!(f.service.claims.batch().await, [text(&first, "/operationId")]);
        assert_eq!(f.runs().await.len(), 1);
    });
}

#[test]
fn serializes_compatible_callers_through_separate_file_claim_stores_and_publishes_once() {
    local(async {
        let f = admission().await;
        let other = f.another_service(2_000);
        let command = command();
        let (first, second) = tokio::join!(submit(&f, &command), other.admit(&command, "same-intent", &f.owner));
        let (mut first, mut second) = (first.unwrap(), second.unwrap());
        assert_eq!(first["operationId"], second["operationId"]);
        // A contender may exhaust the bounded lock wait before the owner publishes.
        // Once both calls finish, the same key must converge without another admission.
        if first["state"] == "in-progress" {
            assert_eq!(first["recovery"], "inspect-or-retry");
            first = submit(&f, &command).await.unwrap();
        }
        if second["state"] == "in-progress" {
            assert_eq!(second["recovery"], "inspect-or-retry");
            second = other.admit(&command, "same-intent", &f.owner).await.unwrap();
        }
        is_accepted(&first);
        is_accepted(&second);
        assert_eq!(second["operationId"], first["operationId"]);
        assert_eq!(second["result"], first["result"]);
        assert_eq!(f.service.claims.batch().await, [text(&first, "/operationId")]);
        assert_eq!(f.runs().await.len(), 1);
        assert_eq!(f.stores().requests.list().await.unwrap(), []);
        let made = (f.starts(), f.tap.times(&Call::Capture), f.tap.times(&Call::Run));
        assert_eq!(made, (1, 2, 0));
    });
}

#[test]
fn bounds_a_held_owner_contender_and_rechecks_authority_on_same_key_retry() {
    for revoked in [false, true] {
        local(async {
            let f = Rc::new(admission().await);
            // Only the contender's wait is shortened: it spends all of it, because the owner is held
            // until it gives up. The owner's service keeps the fixture's two seconds.
            let other = f.another_service(150);
            let (held, release) = Promise::<()>::with_resolver();
            let (ready, entered) = Promise::<()>::with_resolver();
            let entered = Rc::new(entered);
            // Fresh validation succeeds. Hold prepare under the operation lock until the contender
            // exhausts its own acquisition budget.
            let captures = Cell::new(0);
            f.tap.before(Rc::new(move |call| {
                captures.set(captures.get() + usize::from(*call == Call::Capture));
                let holds = *call == Call::Capture && captures.get() == 2;
                let (held, entered) = (held.clone(), entered.clone());
                Box::pin(async move {
                    if holds {
                        entered.resolve(());
                        held.await;
                    }
                    Ok(())
                })
            }));
            let owner = Promise::spawn({
                let f = f.clone();
                async move { submit(&f, &command()).await }
            });
            tokio::select! {
                () = ready => {}
                _ = owner.clone() => panic!("the owner completed before entering the prepare barrier"),
            }
            let contender = other.admit(&command(), "same-intent", &f.owner).await;
            release.resolve(());
            let first = owner.await.unwrap();
            let contender = contender.unwrap();
            assert_includes(
                &contender,
                json!({ "state": "in-progress", "recovery": "inspect-or-retry" }),
            );
            is_accepted(&first);
            assert_eq!(first["replayed"], false);
            assert_eq!(contender["operationId"], first["operationId"]);
            let id = text(&first, "/operationId");
            let record = f.service.claims.record(id).await;
            if revoked {
                f.owner
                    .check
                    .refuse_once(run_state("Authority revoked after contention"));
            }
            let again = other.admit(&command(), "same-intent", &f.owner).await;
            if revoked {
                assert_eq!(again.unwrap_err().message(), "Authority revoked after contention");
            } else {
                assert_eq!(again.unwrap(), replayed(&first));
            }
            assert_eq!(f.service.claims.record(id).await, record);
            assert_eq!(f.service.claims.batch().await, [id]);
            assert_eq!(f.runs().await.len(), 1);
            assert_eq!(f.stores().requests.list().await.unwrap(), []);
            let made = (f.starts(), f.tap.times(&Call::Capture), f.tap.times(&Call::Run));
            assert_eq!(made, (1, 2, 0));
        });
    }
}

#[test]
fn retains_explicit_uncertainty_when_prepare_revalidation_fails_after_publication() {
    local(async {
        let f = admission().await;
        let captures = Cell::new(0);
        f.tap.before(hook(move |call| {
            captures.set(captures.get() + usize::from(*call == Call::Capture));
            if *call == Call::Capture && captures.get() == 2 {
                let message = "generation moved after claim publication";
                return Err(OrreryError::new(ErrorCode::ConfigStale, message));
            }
            Ok(())
        }));
        refused(submit(&f, &command()).await, ErrorCode::ConfigStale);
        let ids = f.service.claims.batch().await;
        let [id] = ids.as_slice() else { panic!("{ids:?}") };
        let record = f.service.claims.record(id).await;
        assert_eq!(record.phase, RetryPhase::Claimed);
        let retried = submit(&f, &command()).await.unwrap();
        assert_includes(&retried, json!({ "state": "in-progress", "operationId": id }));
        assert_eq!(f.tap.times(&Call::Capture), 2);
        assert_eq!(f.service.claims.record(id).await.binding, record.binding);
        assert_eq!(f.runs().await, Vec::<String>::new());
        assert_eq!(f.stores().requests.list().await.unwrap(), []);
        assert_eq!(f.tap.count(Call::mutates), 0);
    });
}
