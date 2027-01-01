//! packages/engine/test/memory-admitting-1941.test.ts (#1941): the `memory.admitting` gate at project
//! memory's admission. A gate is asked only about a note the owner's `auto` method would admit, and can
//! only hold it: a held note stays proposed and waits for a person, and the hold is a `memory.held`
//! record in the journal, by the gate's id and fixed codes only, so the digest shows it to whoever is
//! shown the note. A runner that throws holds; a held note is never asked about again, and stays held
//! without a gate; without a gate nothing else changes. (`held_durable` covers the hold's durability.)
//! Over the stand-in in `consolidation_support`, with a scripted agent writing the answer.

use std::cell::{Cell, RefCell};
use std::fs;
use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, OrreryError, Result, json};
use orrery_core::features::only_features;
use orrery_core::hooks::{
    DeclaredHook, HookCommandVariables, HookDecisionValue, HookOrigin, PathFlavour, hook_command_variables, hook_ref,
    hook_source_id,
};
use orrery_core::memory::*;
use orrery_hooks::hook_runner::{
    HookCommandOutcome, HookCommandRequest, HookCommandResult, HookCompletion, HookProcessSlots,
};
use orrery_hooks::hooks::{
    HOOK_COMPLETION_GATES, HookCompletionGates, HookEnvelopeDaemon, HookEnvelopeRedaction, HookEnvelopeRun,
    HookEnvelopeScope, HookGateScope, HookGatesOptions, HookSetup, HookTrustReader,
};
use orrery_hooks::lifecycle::completion_gates::{MemoryAdmittingGate, MemoryAdmittingVerdict};
use orrery_hooks::lifecycle::gates::{GateDecidedBy, GateVerdict, LifecycleGateRunner};
use orrery_hooks::lifecycle::{GateFailureReason, RawLifecycleEvent};
use orrery_memory::*;
use orrery_model::*;
use orrery_store::*;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::consolidation_support::*;
use super::support::*;

const NOTE: &str = "Use pnpm, not npm.";
const CANARY_TEXT: &str = "hook-hold-canary-1941";

fn with_hooks(test: impl Future<Output = ()>) {
    let _on = only_features(&["project-memory", "hooks"]);
    local(test);
}

fn text(value: &(impl serde::Serialize + ?Sized)) -> String {
    orrery_js::json::stringify(value)
}

/// A gate runner that answers one decision at `memory.admitting`, and keeps what it was asked.
struct FixedGate {
    /// `None`: it fails.
    decision: Option<HookDecisionValue>,
    asked: RefCell<Vec<RawLifecycleEvent>>,
}

fn fixed_gate(decision: Option<HookDecisionValue>) -> Rc<FixedGate> {
    let asked = RefCell::default();
    Rc::new(FixedGate { decision, asked })
}

#[async_trait(?Send)]
impl LifecycleGateRunner for FixedGate {
    fn has(&self, name: HookEventName) -> bool {
        name == HookEventName::MemoryAdmitting
    }

    async fn decide(
        &self,
        event: RawLifecycleEvent,
        _: HookDecisionValue,
        _: Option<AbortSignal>,
    ) -> Result<GateVerdict> {
        self.asked.borrow_mut().push(event);
        let decision = self.decision.ok_or_else(|| OrreryError::plain(CANARY_TEXT))?;
        let review = GateDecidedBy {
            gate_id: "review".to_owned(),
            ..GateDecidedBy::default()
        };
        Ok(GateVerdict {
            decision,
            decided_by: (decision == HookDecisionValue::Hold).then_some(review),
            answers: Vec::new(),
            failures: Vec::new(),
        })
    }
}

/// A completed consolidation of a request whose owner said the note twice, word for word.
async fn consolidated(
    live: MemoryConsolidationSettings,
    gates: Option<Rc<dyn LifecycleGateRunner>>,
) -> (Fixture, RunState) {
    let f = gated(Some(live), gates);
    let ended = ended_request_of(&f.stores, OWNER, "req_c", &[said(NOTE), said(NOTE)]).await;
    let candidates = json!([pnpm(&ended.answers)]);
    f.world.answers(move |_| Some(candidates.clone()));
    f.settle(&ended.request).await;
    let state = f.state(0).await;
    assert_eq!(state.run.status, RunStatus::Completed);
    (f, state)
}

/// The one note there is, which must be in `status`.
async fn the_note(f: &Fixture, status: MemoryStatus) -> String {
    let entries = f.entries().await;
    let [entry] = &entries[..] else { panic!("{entries:?}") };
    assert_eq!((&*entry.text, entry.status), (NOTE, status));
    entry.id.clone()
}

async fn count(f: &Fixture, kind: MemoryEventType) -> usize {
    let events = f.events().await;
    events.iter().filter(|event| event.event_type() == kind).count()
}

#[test]
fn a_hold_keeps_the_note_proposed_for_a_person_visible_in_the_digest_with_the_gates_id() {
    with_hooks(async {
        let gate = fixed_gate(Some(HookDecisionValue::Hold));
        let (f, state) = consolidated(auto(), Some(gate.clone())).await;
        let asked = gate.asked.take();
        let [asked] = &asked[..] else { panic!("{asked:?}") };
        assert_eq!(asked.name, HookEventName::MemoryAdmitting);
        assert_eq!(asked.run_id, Some(f.world.launched(0)));
        assert_eq!(asked.payload["kind"], "convention");
        let id = the_note(&f, MemoryStatus::Proposed).await;
        assert_eq!(count(&f, MemoryEventType::MemoryActivated).await, 0);
        let digest = f.digest().await;
        assert_eq!(digest.admitted, []);
        let waiting: Vec<_> = digest.waiting.iter().map(|entry| &entry.id).collect();
        assert_eq!(waiting, [&id]);
        let [held] = &digest.held[..] else {
            panic!("{:?}", digest.held)
        };
        assert_eq!(
            (&held.entry_id, &*held.hold.gate, held.hold.failed),
            (&id, "review", false)
        );
        assert_eq!(held.hold.failure, None);
        assert!(orrery_js::date::parse(&held.hold.at).is_some());
        // The consolidation's own output says why, by the gate's id.
        let output = text(&state);
        assert!(output.contains("held by memory.admitting gate review"), "{output}");
        let listed = format!(r#""held":[{{"entryId":"{id}","gate":"review","failed":false}}]"#);
        assert!(output.contains(&listed), "{output}");
        // A person still decides: accepting it makes it active, and it leaves the digest.
        f.memory.accept(&owner(), &id, None, none()).await.unwrap();
        assert_eq!(f.digest().await.held, []);
    });
}

#[test]
fn no_objection_admits_as_the_method_would_the_gate_cannot_admit_what_the_method_does_not() {
    with_hooks(async {
        let yes = fixed_gate(Some(HookDecisionValue::Continue));
        let (admitted, _) = consolidated(auto(), Some(yes.clone())).await;
        assert_eq!(yes.asked.borrow().len(), 1);
        the_note(&admitted, MemoryStatus::Active).await;
        assert_eq!(admitted.digest().await.held, []);

        // Under `ask` nothing becomes active, so nothing is asked: a gate has nothing to tighten.
        let never = fixed_gate(Some(HookDecisionValue::Continue));
        let (asking, _) = consolidated(settings(), Some(never.clone())).await;
        assert_eq!(never.asked.borrow().len(), 0);
        the_note(&asking, MemoryStatus::Proposed).await;
    });
}

#[test]
fn a_gate_runner_that_throws_holds_the_note_by_fixed_code_only() {
    with_hooks(async {
        let (f, state) = consolidated(auto(), Some(fixed_gate(None))).await;
        the_note(&f, MemoryStatus::Proposed).await;
        let digest = f.digest().await;
        let [held] = &digest.held[..] else {
            panic!("{:?}", digest.held)
        };
        assert_eq!((&*held.hold.gate, held.hold.failed), ("hooks", true));
        assert_eq!(held.hold.failure.as_deref(), Some("HOOK_GATE_THREW"));
        assert_eq!(GateFailureReason::Threw.code(), "HOOK_GATE_THREW");
        assert!(!text(&state).contains(CANARY_TEXT));
    });
}

#[test]
fn a_held_note_is_never_asked_about_again_and_is_held_without_a_gate_too() {
    with_hooks(async {
        let hold = fixed_gate(Some(HookDecisionValue::Hold));
        let (f, _) = consolidated(auto(), Some(hold)).await;
        let id = the_note(&f, MemoryStatus::Proposed).await;
        let said = f.stores.events.read("run_req_c").await.unwrap();
        let items = said.into_iter().filter_map(|event| {
            let kind = event.event_type().as_str().to_owned();
            let OrreryEventPayload::HumanAnswered(answered) = event.payload else {
                return None;
            };
            Some(MemoryEvidence {
                id: event.id,
                kind,
                origin: MemoryEvidenceOrigin::Person,
                at: event.at,
                run_id: None,
                actor: Some(OWNER.to_owned()),
                text: answered.note.unwrap_or_default(),
                context: None,
            })
        });
        let context = MemoryAdmissionContext {
            place: place(),
            evidence: items.collect(),
            owner: MemoryRecordOwner {
                person: OWNER.to_owned(),
                principal: OWNER.to_owned(),
            },
        };
        assert_eq!(context.evidence.len(), 2);
        let admit = async |gate: Option<MemoryAdmittingGate>| {
            let options = MemoryAdmitOptions {
                consolidation_run_id: "run_again".to_owned(),
                method: MemoryAdmissionMethodName::Auto,
                gate,
                guard: None,
            };
            let proposed = [id.clone()];
            f.memory.admit(&proposed, context.clone(), options).await.unwrap()
        };
        let held = MemoryAdmissionHeld {
            entry_id: id.clone(),
            gate: "review".to_owned(),
            failed: false,
            failure: None,
        };
        // A replay of the admission with a gate that now has no objection: the hold stands, unasked.
        let again = Rc::new(Cell::new(0));
        let asked = again.clone();
        let agrees: MemoryAdmittingGate = Rc::new(move |_| {
            asked.set(asked.get() + 1);
            Box::pin(async { MemoryAdmittingVerdict::Admit })
        });
        let replayed = admit(Some(agrees)).await;
        assert_eq!(again.get(), 0);
        assert_eq!(replayed.admitted, Vec::<String>::new());
        assert_eq!(replayed.held, std::slice::from_ref(&held));
        // The hold is the journal's: one `memory.held` record, and no gate is needed to honour it.
        assert_eq!(count(&f, MemoryEventType::MemoryHeld).await, 1);
        let ungated = admit(None).await;
        assert_eq!(ungated.admitted, Vec::<String>::new());
        assert_eq!(ungated.held, [held]);
        // Someone who is not the note's person is shown neither the note nor its hold.
        let someone = MutationActor {
            credential_id: None,
            ..actor("someone-else")
        };
        let other = f.memory.digest(&someone, MemoryDigestPeriod::default()).await.unwrap();
        assert_eq!(other.waiting, []);
        assert_eq!(other.held, []);
    });
}

fn sha(text: &str) -> String {
    format!("sha256:{}", orrery_sys::crypto::sha256_hex(text))
}

/// Trusts every hook with one pinned program.
struct Pinned(String);

#[async_trait(?Send)]
impl HookTrustReader for Pinned {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        Ok(HookTrustCheck::Trusted(TrustedHook {
            r#ref: hook.r#ref.clone(),
            trust_hash: sha("t"),
            program: Some(self.0.clone()),
            program_digest: Some(sha("p")),
            interpreter: None,
            server_definition: None,
        }))
    }

    fn current_sync(&self, _: &str) -> Result<Option<HookTrustRecord>> {
        Ok(None)
    }
}

/// A daemon hook at `memory.admitting`, whose program is in the configuration's hooks directory.
fn declared() -> DeclaredHook {
    let definition = json!({
        "id": "review", "event": "memory.admitting", "command": { "program": "${ORRERY_HOOKS_DIR}/gate.sh" },
    });
    DeclaredHook {
        source_id: hook_source_id(&HookOrigin::Daemon),
        r#ref: hook_ref(&HookOrigin::Daemon, "review"),
        definition: HOOK_DEFINITION_SCHEMA.read(&definition).unwrap(),
        origin: HookOrigin::Daemon,
    }
}

#[test]
fn a_configured_command_hook_holds_what_it_wrote_is_in_no_record() {
    with_hooks(async {
        let dir = tempfile::tempdir().unwrap();
        let base = orrery_testkit::real_path(dir.path());
        let path = |name: &str| base.join(name).to_str().unwrap().to_owned();
        let (config_dir, pinned) = (path("config"), path("pinned"));
        fs::create_dir_all(path("config/hooks")).unwrap();
        fs::write(path("config/hooks/gate.sh"), "#!/bin/sh\n").unwrap();
        fs::write(&pinned, "#!/bin/sh\n").unwrap();
        let daemon = HookEnvelopeDaemon {
            instance_id: "i".to_owned(),
            workspace_id: "w".to_owned(),
            orrery_version: "0.10.0".to_owned(),
            protocol: "2.134".to_owned(),
        };
        let slots = HookProcessSlots::new(2).unwrap();
        let mut setup = HookSetup::new(Rc::new(Pinned(pinned)), daemon, base.to_str().unwrap(), slots);
        let calls: Rc<RefCell<Vec<HookCommandRequest>>> = Rc::default();
        let called = calls.clone();
        setup.runner = Some(Rc::new(move |request, _| {
            called.borrow_mut().push(request);
            let (outcome, hold) = (HookCommandOutcome::Blocked, HookDecisionValue::Hold);
            let mut result = HookCommandResult::new(outcome, hold, HookCompletion::Verified);
            result.reason = Some(format!("hold it {CANARY_TEXT}"));
            result.exit_code = Some(2);
            result.stderr = CANARY_TEXT.to_owned();
            result.scratch_removed = true;
            result.duration_ms = 1;
            Box::pin(async move { Ok(result) })
        }));
        let scope = move |event: RawLifecycleEvent| {
            let run_id = event.run_id.clone().unwrap();
            HookGateScope {
                hooks: vec![declared()],
                variables: hook_command_variables(&config_dir, PathFlavour::Posix),
                run: Some(HookEnvelopeScope {
                    run: HookEnvelopeRun {
                        id: run_id.clone(),
                        root_run_id: run_id,
                        workflow_id: "memory-consolidate".to_owned(),
                        workflow_version: "1".to_owned(),
                    },
                    step: None,
                    secrets: HookEnvelopeRedaction::new(|value| value),
                }),
                allowed_urls: None,
            }
        };
        let scope = Rc::new(move |event| {
            let scope = scope(event);
            Box::pin(async move { Ok(Some(scope)) }) as _
        });
        let options = HookGatesOptions::new(setup, scope, Rc::new(|_| Box::pin(async { Ok(Vec::new()) })));
        let gates = HookCompletionGates::new(options, &HOOK_COMPLETION_GATES).unwrap();

        let (f, state) = consolidated(auto(), Some(Rc::new(gates))).await;
        let calls = calls.take();
        let [call] = &calls[..] else {
            panic!("{} calls", calls.len())
        };
        let envelope: Json = orrery_js::json::parse_slice(&call.envelope).unwrap();
        let sent = envelope["payload"]["text"].as_object().unwrap();
        assert!(!sent.contains_key("text"), "{sent:?}");
        the_note(&f, MemoryStatus::Proposed).await;
        let digest = f.digest().await;
        let [held] = &digest.held[..] else {
            panic!("{:?}", digest.held)
        };
        assert_eq!((&*held.hold.gate, held.hold.failed), ("review", false));
        let journal = text(&f.events().await);
        assert!(journal.contains("memory.held"));
        for recorded in [text(&state), format!("{digest:?}"), journal, f.log(0).await] {
            assert!(!recorded.contains(CANARY_TEXT), "{recorded}");
        }
    });
}

#[test]
fn without_a_gate_the_flag_off_admission_and_the_digest_are_as_before() {
    let _off = only_features(&["project-memory"]);
    local(async {
        let (f, state) = consolidated(auto(), None).await;
        the_note(&f, MemoryStatus::Active).await;
        // Empty here is the TypeScript's absent `held`: the daemon's method leaves it out of its answer.
        assert_eq!(f.digest().await.held, []);
        assert!(!text(&state).contains(r#""held""#));
        assert_eq!(count(&f, MemoryEventType::MemoryHeld).await, 0);
    });
}
