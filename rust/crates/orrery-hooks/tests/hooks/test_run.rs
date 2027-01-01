//! `hooks-test-run-1944.test.ts` (protocol 2.133): `test_hook`, what `hooks.test` runs. A gate's
//! answer is reported, from a verified end only; an untrusted hook, a host with no containment, an
//! event the hook does not name and missing run context are refused before anything starts; nothing a
//! hook wrote is returned.

use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_core::features::only_features;
use orrery_core::hooks::{DeclaredHook, HookDecisionValue as Decision};
use orrery_hooks::hook_runner::{
    HookCommandFailure, HookCommandLine, HookCommandOutcome as Outcome, HookCommandResult, HookCompletion,
    HookContainment, HookContainmentChoice, HookContainmentKind, HookContainmentRefusal, HookContainmentRefusalCode,
    HookEnv, HookLaunch,
};
use orrery_hooks::hooks::*;
use orrery_hooks::lifecycle::LifecycleEvent;
use orrery_model::{HookAssurance, HookEventName as Event};
use orrery_store::{HookFailureReason, HookUntrustedReason};
use orrery_testkit::local;

use crate::fixtures::{RUN, STEP};
use crate::support::*;

const CANARY: &str = "hook-written-canary";

fn tool_pre() -> LifecycleEvent {
    let event = json!({
        "version": 1,
        "name": "tool.pre",
        "at": "2026-12-10T21:00:00.000Z",
        "runId": RUN,
        "stepRunId": STEP,
        "payload": {
            "toolCallId": "toolu_01",
            "tool": "Bash",
            "kind": "execute",
            "title": { "text": "Run psql against the staging database", "length": 37 },
            "paths": [],
            "decision": "allow",
            "basis": "rule",
        },
    });
    LifecycleEvent::from_json(&event).unwrap()
}

/// `tool.pre`, in its run and step.
fn asked() -> HookTestEvent {
    HookTestEvent {
        event: tool_pre(),
        run: Some(HookEnvelopeScope {
            run: HookEnvelopeRun {
                id: RUN.to_owned(),
                root_run_id: RUN.to_owned(),
                workflow_id: "ai-sdlc".to_owned(),
                workflow_version: "3".to_owned(),
            },
            step: Some(HookEnvelopeStep::new(
                STEP.to_owned(),
                "build".to_owned(),
                "agent".to_owned(),
                1,
            )),
            secrets: HookEnvelopeRedaction::new(|value| value),
        }),
    }
}

fn guard(more: Json) -> DeclaredHook {
    let mut definition = json!({ "event": "tool.pre" });
    for (key, value) in more.as_object().unwrap() {
        definition[key] = value.clone();
    }
    hook("guard", definition)
}

struct PidNamespace;

impl HookContainment for PidNamespace {
    fn kind(&self) -> HookContainmentKind {
        HookContainmentKind::PidNamespace
    }

    fn best(&self) -> HookCompletion {
        HookCompletion::Verified
    }

    fn launch(&self, _: &HookCommandLine, _: &str, _: &HookEnv) -> HookLaunch {
        unreachable!("a stub runner launches nothing")
    }
}

fn contained() -> HookContainmentChoice {
    Ok(Rc::new(PidNamespace))
}

fn uncontained() -> HookContainmentChoice {
    Err(HookContainmentRefusal {
        code: HookContainmentRefusalCode::Unavailable,
        message: "none".to_owned(),
    })
}

/// A `deny`, with text of the hook's own in every place it can write.
fn denied() -> HookCommandResult {
    let mut result = decided(Outcome::Blocked, Decision::Deny);
    result.reason = Some(CANARY.to_owned());
    result.exit_code = Some(2);
    result.containment = Some(HookContainmentKind::PidNamespace);
    result.stderr = CANARY.to_owned();
    result.duration_ms = 12;
    result
}

struct Test {
    fixture: Fixture,
    trust: Rc<Trust>,
    runner: Runner,
    options: HookTestOptions,
}

impl Test {
    /// A host with a containment, whose runner answers with `result`.
    fn of(result: HookCommandResult) -> Self {
        let fixture = Fixture::new();
        let trust = Trust::with_digest(&fixture, sha("y"));
        let runner = Runner::new();
        let mut setup = fixture.setup(trust.clone());
        setup.runner = Some(runner.answering(move |_, _| result.clone()));
        let options = HookTestOptions {
            setup,
            variables: fixture.variables(),
            roots: Some(Rc::new(|| Box::pin(async { Ok(Vec::new()) }))),
            signal: None,
            containment: Some(Rc::new(contained)),
        };
        Test {
            fixture,
            trust,
            runner,
            options,
        }
    }

    async fn ask(&self, hook: &DeclaredHook, event: HookTestEvent) -> Result<HookTestResult, OrreryError> {
        test_hook(hook, event, &self.options).await
    }

    /// The result for the guard at `tool.pre`.
    async fn result(&self) -> HookTestResult {
        self.ask(&guard(json!({})), asked()).await.unwrap()
    }

    /// Why nothing runs for `hook` at `event`: the error's code and details. Nothing ran.
    async fn refusal(&self, hook: &DeclaredHook, event: HookTestEvent) -> (ErrorCode, Json) {
        let error = self.ask(hook, event).await.unwrap_err();
        assert_eq!(self.runner.count(), 0);
        assert!(!format!("{error:?} {error}").contains(CANARY));
        (error.code().clone(), Json::Object(error.details().unwrap().clone()))
    }

    async fn refused(&self, hook: &DeclaredHook, event: HookTestEvent, reason: &str) {
        let expected = json!({ "hookRef": "daemon/guard", "reason": reason });
        assert_eq!(self.refusal(hook, event).await, (ErrorCode::HookRefused, expected));
    }
}

#[test]
fn reports_a_gates_decision_from_a_verified_end_and_nothing_the_hook_wrote() {
    local(async {
        let test = Test::of(denied());
        let result = test.result().await;
        assert_eq!(
            result,
            HookTestResult {
                hook_ref: "daemon/guard".to_owned(),
                delivery_id: result.delivery_id.clone(),
                event: Event::ToolPre,
                matched: true,
                outcome: HookTestOutcome::Ok,
                decision: Some("deny".to_owned()),
                reason_code: None,
                completion: HookCompletion::Verified,
                assurance: None,
                containment: Some(HookContainmentKind::PidNamespace),
                exit_code: Some(2),
                duration_ms: 12,
            }
        );
        let id = result.delivery_id.strip_prefix("hd_").unwrap();
        assert_eq!(id.len(), 26);
        let crockford = |letter: char| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(letter);
        assert!(id.chars().all(crockford), "{id}");
        assert!(!format!("{result:?}").contains(CANARY));

        // The pinned copy, the trusted digest, and the envelope for this test's own delivery id.
        {
            let calls = test.runner.calls.borrow();
            assert_eq!(calls[0].program.path, test.fixture.pinned);
            assert_eq!(calls[0].program.digest, sha("y"));
            assert_eq!(calls[0].delivery_id, result.delivery_id);
            let run = calls[0].run.as_ref().unwrap();
            assert_eq!((run.id.as_str(), run.step_run_id.as_deref()), (RUN, Some(STEP)));
        }
        let envelope = test.runner.envelopes().remove(0);
        assert_eq!(envelope["deliveryId"], json!(result.delivery_id));
        assert_eq!(envelope["redelivery"], json!(false));

        // Two tests never share a delivery id.
        assert_ne!(test.result().await.delivery_id, result.delivery_id);
    });
}

#[test]
fn takes_no_decision_from_an_end_it_could_not_verify() {
    local(async {
        let mut seen = denied();
        seen.completion = HookCompletion::Observed;
        let result = Test::of(seen).result().await;
        assert_eq!(result.outcome, HookTestOutcome::Failed);
        assert_eq!(result.reason_code, Some(HookFailureReason::CompletionUnverified));
        assert_eq!(result.completion, HookCompletion::Observed);
        assert_eq!(result.decision, None);
    });
}

/// #2073.
#[test]
fn takes_a_decision_from_the_end_a_windows_job_object_showed_and_says_what_it_assures() {
    local(async {
        let mut seen = denied();
        seen.completion = HookCompletion::Observed;
        seen.assurance = Some(HookAssurance::Job);
        seen.containment = Some(HookContainmentKind::JobObject);
        let result = Test::of(seen).result().await;
        assert_eq!(result.outcome, HookTestOutcome::Ok);
        assert_eq!(result.decision.as_deref(), Some("deny"));
        assert_eq!(result.completion, HookCompletion::Observed);
        assert_eq!(result.assurance, Some(HookAssurance::Job));
        assert_eq!(result.containment, Some(HookContainmentKind::JobObject));
    });
}

#[test]
fn says_by_fixed_code_why_a_run_gave_no_answer() {
    local(async {
        let failed = |outcome, failure| {
            let mut result = decided(outcome, Decision::Deny);
            result.failure = failure;
            result
        };
        let mut never_ran = failed(Outcome::Failed, Some(HookCommandFailure::Spawn));
        never_ran.completion = HookCompletion::NotStarted;
        let cases = [
            (never_ran, HookFailureReason::Spawn),
            (
                failed(Outcome::Failed, Some(HookCommandFailure::ExitCode)),
                HookFailureReason::ExitCode,
            ),
            (failed(Outcome::Timeout, None), HookFailureReason::Timeout),
            (failed(Outcome::Failed, None), HookFailureReason::DecisionInvalid),
        ];
        for (seen, reason) in cases {
            let result = Test::of(seen).result().await;
            assert_eq!((result.outcome, result.decision), (HookTestOutcome::Failed, None));
            assert_eq!(result.reason_code, Some(reason));
        }
    });
}

#[test]
fn runs_the_hook_for_an_event_its_matcher_does_not_take_and_says_so() {
    local(async {
        let test = Test::of(denied());
        let hook = guard(json!({ "match": { "tool": "Read" } }));
        let result = test.ask(&hook, asked()).await.unwrap();
        assert_eq!((result.matched, result.outcome), (false, HookTestOutcome::Ok));
        assert_eq!(test.runner.count(), 1);
    });
}

#[test]
fn refuses_before_anything_starts() {
    local(async {
        let untrusted = Test::of(denied());
        untrusted
            .trust
            .distrust("daemon/guard", HookUntrustedReason::ProgramChanged);
        assert_eq!(
            untrusted.refusal(&guard(json!({})), asked()).await,
            (
                ErrorCode::HookUntrusted,
                json!({ "hookRef": "daemon/guard", "reason": "program-changed" })
            )
        );

        let mut host = Test::of(denied());
        host.options.containment = Some(Rc::new(uncontained));
        assert_eq!(
            host.refusal(&guard(json!({})), asked()).await,
            (
                ErrorCode::HookRefused,
                json!({
                    "hookRef": "daemon/guard",
                    "reason": "no-containment",
                    "refusal": "HOOK_CONTAINMENT_UNAVAILABLE",
                })
            )
        );

        let host = Test::of(denied());
        let outside = |event| HookTestEvent { event, run: None };
        let started = LifecycleEvent {
            name: Event::DaemonStarted,
            at: tool_pre().at,
            run_id: None,
            step_run_id: None,
            payload: Default::default(),
        };
        host.refused(&guard(json!({})), outside(started), "event-not-handled")
            .await;
        host.refused(&guard(json!({})), outside(tool_pre()), "context-unavailable")
            .await;
        host.refused(&guard(json!({ "enabled": false })), asked(), "disabled")
            .await;

        let mut invalid = tool_pre();
        invalid.payload.insert("decision".to_owned(), json!("perhaps"));
        host.refused(&guard(json!({})), outside(invalid), "event-invalid").await;
        let post = json!({ "event": "daemon.started", "http": { "url": "https://h.example.test/x" } });
        host.refused(&hook("guard", post), asked(), "handler-unavailable").await;
    });
}

#[test]
fn refuses_a_hook_whose_trust_cannot_be_checked_or_whose_program_agents_can_write() {
    local(async {
        let mut broken = Test::of(denied());
        broken.options.setup.trust = Rc::new(BrokenTrust(CANARY));
        broken.refused(&guard(json!({})), asked(), "trust-check-failed").await;

        let mut writable = Test::of(denied());
        let root = orrery_core::hooks::HookRefusedRoot {
            source: "session".to_owned(),
            path: writable.fixture.config_dir.clone(),
        };
        writable.options.roots = Some(Rc::new(move || {
            let root = root.clone();
            Box::pin(async move { Ok(vec![root]) })
        }));
        writable
            .refused(&guard(json!({})), asked(), "program-in-writable-root")
            .await;
    });
}

#[test]
fn a_route_that_goes_away_after_the_check_is_still_a_refusal() {
    local(async {
        let mut gone = not_started(HookCommandFailure::Refused, CANARY);
        gone.refusal = Some(HookContainmentRefusalCode::Unavailable);
        let test = Test::of(gone);
        let error = test.ask(&guard(json!({})), asked()).await.unwrap_err();
        assert!(error.is(ErrorCode::HookRefused));
        assert_eq!(error.details().unwrap()["refusal"], "HOOK_CONTAINMENT_UNAVAILABLE");
        assert!(!format!("{error:?}").contains(CANARY));
    });
}

#[test]
fn fails_closed_without_an_authoritative_writable_roots_check() {
    local(async {
        // Missing: no fallback to the configuration's roots; neither trust nor the runner is asked.
        let mut missing = Test::of(denied());
        missing.options.setup.trust = Rc::new(BrokenTrust(CANARY));
        missing.options.roots = None;
        missing
            .refused(&guard(json!({})), asked(), "writable-roots-unavailable")
            .await;

        // Failing: the same refusal, and its message is not passed on.
        let mut failing = Test::of(denied());
        failing.options.roots = Some(Rc::new(|| Box::pin(async { Err(OrreryError::plain(CANARY)) })));
        failing
            .refused(&guard(json!({})), asked(), "writable-roots-unavailable")
            .await;

        // With the resolver: it runs, once.
        let present = Test::of(denied());
        assert_eq!(present.result().await.outcome, HookTestOutcome::Ok);
        assert_eq!(present.runner.count(), 1);
    });
}

#[test]
fn refuses_with_the_flag_off() {
    local(async {
        let test = Test::of(denied());
        let _off = only_features(&[]);
        let error = test.ask(&guard(json!({})), asked()).await.unwrap_err();
        assert!(error.is(ErrorCode::NotSupported));
        assert_eq!(test.runner.count(), 0);
    });
}
