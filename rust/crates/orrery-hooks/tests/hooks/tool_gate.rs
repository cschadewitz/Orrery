//! `hooks-tool-gate-1939.test.ts`: the owner's `tool.pre` and `permission.request` hooks as one
//! session's gate. Every hook is a synthetic definition run by a stub runner and a stub trust store,
//! so each fail-closed path is driven exactly: an untrusted hook, a runner that fails, a timeout, an
//! unverified end, a hook that cannot start, an `http` hook with no handler, and a `hook.ran` that
//! cannot be recorded. `tool.pre` counts each as `deny`; `permission.request` leaves the ask as it
//! was. `hook.ran` is recorded before the answer is returned, and holds nothing the hook wrote.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortSignal, ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::model::PermissionBasis;
use orrery_contracts::agents::tool_hooks::{
    PermissionRequestAnswer, PermissionRequestDecision, PermissionRequestOption, PermissionRequestQuery, ToolHookCall,
    ToolHookDecision, ToolHookEntry, ToolHookName, ToolHookStricter, ToolHooks, ToolPreAnswer, ToolPreDecision,
    ToolPreQuery,
};
use orrery_core::features::only_features;
use orrery_core::hooks::{DeclaredHook, HookDecisionValue as Decision};
use orrery_hooks::hook_runner::{
    HookCommandFailure as Failure, HookCommandOutcome as Outcome, HookCommandRequest, HookCommandResult,
    HookCompletion, HookContainmentKind,
};
use orrery_hooks::hooks::*;
use orrery_js::json::{stringify, to_value};
use orrery_model::HookAssurance;
use orrery_protocol::{HOOK_ASK_NOTES_SCHEMA, HookAskNoteHooks, HookAskNotesNotes};
use orrery_store::HookUntrustedReason;
use orrery_testkit::{assert_includes, local, local_paused};

use crate::support::*;

pub const RUN: &str = "run_01";
pub const STEP: &str = "step_01";
const CANARY: &str = "canary-1939-not-for-hooks";

fn replacing(secret: &'static str) -> HookEnvelopeRedaction {
    HookEnvelopeRedaction::new(move |value| match value {
        Json::String(text) => Json::String(text.replace(secret, "[REDACTED]")),
        other => other,
    })
}

fn context(secrets: HookEnvelopeRedaction) -> HookToolContext {
    let scope = HookEnvelopeScope {
        run: HookEnvelopeRun {
            id: RUN.to_owned(),
            root_run_id: RUN.to_owned(),
            workflow_id: "ai-sdlc".to_owned(),
            workflow_version: "3".to_owned(),
        },
        step: Some(HookEnvelopeStep {
            agent_id: Some("claude".to_owned()),
            host_id: Some("local".to_owned()),
            ..HookEnvelopeStep::new(STEP.to_owned(), "build".to_owned(), "agent".to_owned(), 1)
        }),
        secrets,
    };
    Rc::new(move || Some(scope.clone()))
}

/// A gate over `hooks` with a recording runner and a recording `hook.ran`.
pub struct Gate {
    gate: HookToolGate,
    runner: Runner,
    /// What was run and recorded, in order.
    log: Rc<RefCell<Vec<String>>>,
    /// Every `hook.ran`, as the log holds it.
    pub ran: Rc<RefCell<Vec<Json>>>,
    _fixture: Fixture,
}

pub fn try_gate(
    fixture: Fixture,
    hooks: Vec<DeclaredHook>,
    run: impl Fn(&HookCommandRequest) -> Result<HookCommandResult> + 'static,
    change: impl FnOnce(&mut HookToolGateOptions),
) -> Result<Gate> {
    let runner = Runner::new();
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    let ran: Rc<RefCell<Vec<Json>>> = Rc::default();
    let mut setup = fixture.setup(Trust::all(&fixture));
    setup.runner = Some(runner.trying({
        let log = log.clone();
        move |request, _| {
            log.borrow_mut().push(format!("run:{}", request.hook_id));
            run(request)
        }
    }));
    let roots = fixture.roots();
    let mut options = HookToolGateOptions {
        setup,
        hooks,
        variables: fixture.variables(),
        context: context(replacing(CANARY)),
        writable_roots: Rc::new(move || {
            let roots = roots.clone();
            Box::pin(async move { Ok(roots) })
        }),
        agent_host: None,
        allowed_urls: None,
        clock: None,
        ran: {
            let (log, ran) = (log.clone(), ran.clone());
            Rc::new(move |run_id, payload| {
                assert_eq!(run_id, RUN);
                let outcome = payload.outcome.as_str();
                log.borrow_mut().push(format!("ran:{}:{outcome}", payload.hook_id));
                ran.borrow_mut().push(to_value(&payload));
                Box::pin(async { Ok(()) })
            })
        },
    };
    change(&mut options);
    Ok(Gate {
        gate: HookToolGate::new(options)?,
        runner,
        log,
        ran,
        _fixture: fixture,
    })
}

fn gate(hooks: Vec<DeclaredHook>, run: impl Fn(&HookCommandRequest) -> HookCommandResult + 'static) -> Gate {
    try_gate(Fixture::new(), hooks, move |request| Ok(run(request)), |_| {}).unwrap()
}

impl Gate {
    async fn tool_pre(&self) -> ToolPreAnswer {
        self.tool_pre_of(ToolPreDecision::Allow).await
    }

    pub async fn tool_pre_of(&self, decision: ToolPreDecision) -> ToolPreAnswer {
        let query = ToolPreQuery { call: call(), decision };
        self.gate.tool_pre(query, AbortSignal::never()).await.unwrap()
    }

    pub async fn asked(&self) -> PermissionRequestAnswer {
        let query = PermissionRequestQuery {
            call: call(),
            options: vec![PermissionRequestOption {
                id: "allow".to_owned(),
                label: "Allow once".to_owned(),
            }],
        };
        let hooks = ToolHooks::permission_request(&self.gate).unwrap();
        hooks.permission_request(query, AbortSignal::never()).await.unwrap()
    }

    fn note(&self) -> Option<ToolHookAskNote> {
        self.gate.ask_note(Some("tc_1"))
    }

    /// The one `hook.ran` recorded.
    fn only_ran(&self) -> Json {
        let ran = self.ran.borrow();
        assert_eq!(ran.len(), 1);
        ran[0].clone()
    }
}

fn call() -> ToolHookCall {
    ToolHookCall {
        tool_call_id: Some("tc_1".to_owned()),
        tool: "Bash".to_owned(),
        kind: "execute".to_owned(),
        title: format!("psql prod {CANARY}"),
        paths: Vec::new(),
        basis: PermissionBasis::Default,
    }
}

fn pre(id: &str) -> DeclaredHook {
    hook(id, json!({ "event": "tool.pre" }))
}

fn request(id: &str) -> DeclaredHook {
    hook(id, json!({ "event": "permission.request" }))
}

fn deny() -> HookCommandResult {
    HookCommandResult {
        reason: Some(format!("no {CANARY}")),
        ..decided(Outcome::Blocked, Decision::Deny)
    }
}

fn ask() -> HookCommandResult {
    decided(Outcome::Blocked, Decision::Ask)
}

fn noting(note: impl Into<String>) -> HookCommandResult {
    HookCommandResult {
        note: Some(note.into()),
        ..verified()
    }
}

fn denied_by(id: &str) -> Vec<ToolHookEntry> {
    vec![ToolHookEntry {
        hook_ref: format!("daemon/{id}"),
        hook_id: id.to_owned(),
        decision: ToolHookStricter::Deny,
    }]
}

fn card_note(id: &str, note: &str) -> HookAskNotesNotes {
    HookAskNotesNotes {
        hook_ref: format!("daemon/{id}"),
        hook_id: id.to_owned(),
        note: note.to_owned(),
    }
}

fn card_hook(id: &str) -> HookAskNoteHooks {
    HookAskNoteHooks {
        hook_ref: format!("daemon/{id}"),
        hook_id: id.to_owned(),
    }
}

fn continued() -> PermissionRequestAnswer {
    PermissionRequestAnswer {
        decision: PermissionRequestDecision::Continue,
        hooks: None,
    }
}

#[test]
fn with_the_flag_off_the_gate_is_not_made() {
    let fixture = Fixture::new();
    let _off = only_features(&[]);
    let Err(refused) = try_gate(fixture, vec![pre("g")], |_| Ok(verified()), |_| {}) else {
        panic!("made with the flag off");
    };
    assert!(refused.is(ErrorCode::NotSupported));
}

mod tool_pre {
    use super::*;

    #[test]
    fn a_hooks_deny_is_the_answer_named_by_reference_and_id_recorded_before_it_is_returned() {
        local(async {
            let made = gate(vec![pre("no-prod")], |_| deny());
            let answer = made.tool_pre().await;
            assert_eq!(answer.decision, ToolHookDecision::Deny);
            assert_eq!(answer.hooks, Some(denied_by("no-prod")));
            assert_eq!(*made.log.borrow(), ["run:no-prod", "ran:no-prod:blocked"]);
            let ran = made.only_ran();
            assert_eq!(ran["event"], "tool.pre");
            assert_eq!(ran["decision"], "deny");
            assert_eq!(ran["completion"], "verified");
            assert_eq!(ran["stepRunId"], STEP);
            // Nothing a hook wrote, nor the canary the run's redaction knows, is recorded or sent.
            let recorded = stringify(&ran);
            assert!(!recorded.contains(CANARY), "{recorded}");
            assert!(!recorded.contains("no "), "{recorded}");
            let sent = made.runner.calls.borrow()[0].envelope.clone();
            assert!(!String::from_utf8(sent).unwrap().contains(CANARY));
        });
    }

    #[test]
    fn a_hooks_ask_turns_an_allow_into_an_ask_and_the_asks_note_names_the_hook_once() {
        local(async {
            let made = gate(vec![pre("review")], |_| ask());
            assert_eq!(made.tool_pre().await.decision, ToolHookDecision::Ask);
            let note = ToolHookAskNote {
                hooks: Some(vec![card_hook("review")]),
                notes: None,
            };
            assert_eq!(made.note(), Some(note));
            assert_eq!(made.note(), None);
        });
    }

    #[test]
    fn stops_at_the_first_deny_no_later_hook_runs() {
        local(async {
            let made = gate(vec![pre("a"), pre("b")], |_| deny());
            assert_eq!(made.tool_pre().await.decision, ToolHookDecision::Deny);
            assert_eq!(made.runner.hooks(), ["a"]);
        });
    }

    #[test]
    fn runs_only_the_hooks_whose_matcher_takes_the_call() {
        local(async {
            let psql = hook("psql", json!({ "event": "tool.pre", "match": { "tool": "Read" } }));
            let made = gate(vec![psql], |_| deny());
            let answer = made.tool_pre().await;
            assert_eq!(answer.decision, ToolHookDecision::Continue);
            assert_eq!(answer.hooks, None);
            assert_eq!(made.runner.count(), 0);
        });
    }

    /// `made`'s one hook, `guard`, denies, and is recorded by `code`.
    async fn denies(made: Gate, code: &str) {
        let answer = made.tool_pre_of(ToolPreDecision::Ask).await;
        assert_eq!(answer.decision, ToolHookDecision::Deny, "{code}");
        assert_eq!(answer.hooks, Some(denied_by("guard")), "{code}");
        let ran = made.only_ran();
        assert_eq!(ran["decision"], "deny", "{code}");
        assert_eq!(ran["reasonCode"], code);
        assert!(!stringify(&ran).contains(CANARY));
    }

    #[test]
    fn an_untrusted_hook_or_a_trust_check_that_fails_denies() {
        local(async {
            let fixture = Fixture::new();
            let trust = Trust::all(&fixture);
            trust.distrust("daemon/guard", HookUntrustedReason::Untrusted);
            let untrusted = |options: &mut HookToolGateOptions| options.setup.trust = trust;
            let made = try_gate(fixture, vec![pre("guard")], |_| Ok(verified()), untrusted).unwrap();
            denies(made, "untrusted").await;

            let broken = |options: &mut HookToolGateOptions| options.setup.trust = Rc::new(BrokenTrust(CANARY));
            let made = try_gate(Fixture::new(), vec![pre("guard")], |_| Ok(verified()), broken).unwrap();
            denies(made, "trust-check-failed").await;
        });
    }

    #[test]
    fn a_runner_that_fails_denies() {
        local(async {
            let throws = |_: &HookCommandRequest| Err(OrreryError::plain(CANARY));
            let made = try_gate(Fixture::new(), vec![pre("guard")], throws, |_| {}).unwrap();
            denies(made, "handler-error").await;
        });
    }

    /// #2073.
    #[test]
    fn a_windows_answer_counts_and_its_end_is_recorded_as_job_scoped_never_verified() {
        let windows = |assurance| HookCommandResult {
            completion: HookCompletion::Observed,
            containment: Some(HookContainmentKind::JobObject),
            assurance,
            ..ask()
        };
        local(async {
            let counted = gate(vec![pre("no-prod")], move |_| windows(Some(HookAssurance::Job)));
            assert_eq!(counted.tool_pre().await.decision, ToolHookDecision::Ask);
            assert_includes(
                &counted.only_ran(),
                json!({ "decision": "ask", "completion": "observed", "assurance": "job" }),
            );
            // The same end without the job's assurance is not read: the gate fails closed.
            let refused = gate(vec![pre("no-prod")], move |_| windows(None));
            assert_eq!(refused.tool_pre().await.decision, ToolHookDecision::Deny);
            let ran = refused.only_ran();
            assert_includes(
                &ran,
                json!({ "outcome": "failed", "reasonCode": "completion-unverified" }),
            );
            assert_eq!(ran.get("assurance"), None);
        });
    }

    #[test]
    fn a_timeout_invalid_output_an_unverified_end_and_a_refusal_to_run_deny() {
        let unverified = |completion| HookCommandResult {
            completion,
            ..verified()
        };
        let refused = HookCommandResult {
            exit_code: None,
            completion: HookCompletion::NotStarted,
            ..failed_with(Outcome::Failed, Decision::Continue, Failure::Refused)
        };
        let cases = [
            (
                failed_with(Outcome::Timeout, Decision::Deny, Failure::Timeout),
                "timeout",
            ),
            (
                failed_with(Outcome::Failed, Decision::Deny, Failure::StdoutInvalid),
                "stdout-invalid",
            ),
            (unverified(HookCompletion::Observed), "completion-unverified"),
            (unverified(HookCompletion::Unknown), "completion-unverified"),
            (refused, "refused"),
        ];
        local(async {
            for (result, code) in cases {
                denies(gate(vec![pre("guard")], move |_| result.clone()), code).await;
            }
        });
    }

    #[test]
    fn an_http_hook_whose_url_is_not_allowed_denies_rather_than_letting_the_call_through() {
        local(async {
            let remote = json!({ "event": "tool.pre", "http": { "url": "https://hooks.example/gate" } });
            let made = gate(vec![hook("remote", remote)], |_| verified());
            assert_eq!(made.tool_pre().await.decision, ToolHookDecision::Deny);
            assert_eq!(made.runner.count(), 0);
        });
    }

    #[test]
    fn a_hook_ran_that_cannot_be_recorded_counts_as_the_hooks_failure() {
        local(async {
            let full = |options: &mut HookToolGateOptions| {
                options.ran = Rc::new(|_, _| Box::pin(async { Err(OrreryError::plain("disk full")) }));
            };
            let made = try_gate(Fixture::new(), vec![pre("guard")], |_| Ok(verified()), full).unwrap();
            assert_eq!(made.tool_pre().await.decision, ToolHookDecision::Deny);
        });
    }

    #[test]
    fn a_hook_that_hangs_past_its_timeout_denies_within_the_timeout_plus_the_grace() {
        local_paused(async {
            let slow = hook("slow", json!({ "event": "tool.pre", "timeout": 1 }));
            let held = Runner::new();
            let runner = held.hold();
            let holding = |options: &mut HookToolGateOptions| options.setup.runner = Some(runner);
            let made = try_gate(Fixture::new(), vec![slow], |_| Ok(verified()), holding).unwrap();
            let started = tokio::time::Instant::now();
            assert_eq!(made.tool_pre().await.decision, ToolHookDecision::Deny);
            assert!(
                started.elapsed() <= Duration::from_millis(4_050),
                "{:?}",
                started.elapsed()
            );
            assert_eq!(held.held(), 1);
        });
    }

    #[test]
    fn names_a_hook_with_required_coverage_and_is_inactive_with_no_gate_hook_declared() {
        let must = hook("must", json!({ "event": "tool.pre", "coverage": "required" }));
        let named = ToolHookName {
            hook_ref: "daemon/must".to_owned(),
            hook_id: "must".to_owned(),
        };
        assert_eq!(gate(vec![must], |_| verified()).gate.required_coverage(), [named]);
        let observer = hook("obs", json!({ "event": "run.started" }));
        assert!(!gate(vec![observer], |_| verified()).gate.active());
    }

    #[test]
    fn with_no_run_or_step_to_show_every_declared_hook_counts_as_failed() {
        local(async {
            let nowhere = |options: &mut HookToolGateOptions| options.context = Rc::new(|| None);
            let made = try_gate(Fixture::new(), vec![pre("guard")], |_| Ok(verified()), nowhere).unwrap();
            let answer = made.tool_pre().await;
            assert_eq!(answer.decision, ToolHookDecision::Deny);
            assert_eq!(answer.hooks, Some(denied_by("guard")));
            assert_eq!(made.asked().await, continued());
            assert_eq!(made.runner.count(), 0);
        });
    }
}

mod permission_request {
    use super::*;

    #[test]
    fn a_deny_refuses_the_ask_naming_the_hook() {
        local(async {
            let made = gate(vec![request("no-ask")], |_| decided(Outcome::Blocked, Decision::Deny));
            let answer = made.asked().await;
            assert_eq!(answer.decision, PermissionRequestDecision::Deny);
            assert_eq!(answer.hooks, Some(denied_by("no-ask")));
        });
    }

    #[test]
    fn every_failure_leaves_the_ask_unchanged_nothing_answers_it() {
        type Run = fn(&HookCommandRequest) -> Result<HookCommandResult>;
        let failures: [Run; 3] = [
            |_| Err(OrreryError::plain("boom")),
            |_| {
                Ok(HookCommandResult {
                    completion: HookCompletion::Observed,
                    ..decided(Outcome::Blocked, Decision::Deny)
                })
            },
            |_| Ok(failed_with(Outcome::Timeout, Decision::Continue, Failure::Timeout)),
        ];
        local(async {
            for run in failures {
                let made = try_gate(Fixture::new(), vec![request("note")], run, |_| {}).unwrap();
                assert_eq!(made.asked().await, continued());
                assert_eq!(made.ran.borrow()[0]["decision"], "continue");
                // A failed hook's note never reaches the card.
                assert_eq!(made.note(), None);
            }
        });
    }

    #[test]
    fn a_continues_note_goes_to_the_asks_card_once_redacted_and_bounded_and_is_not_recorded() {
        local(async {
            let made = gate(vec![request("explain"), request("long")], |request| {
                match request.hook_id.as_str() {
                    "explain" => noting(format!("  Prod access needs a ticket {CANARY}  ")),
                    _ => noting("x".repeat(600)),
                }
            });
            assert_eq!(made.asked().await, continued());
            let notes = vec![
                card_note("explain", "Prod access needs a ticket [REDACTED]"),
                card_note("long", &"x".repeat(500)),
            ];
            let note = ToolHookAskNote {
                hooks: None,
                notes: Some(notes),
            };
            assert_eq!(made.note(), Some(note));
            assert_eq!(made.note(), None);
            assert!(!stringify(&Json::Array(made.ran.borrow().clone())).contains("Prod access"));
        });
    }

    #[test]
    fn bounds_a_note_as_the_protocol_counts_it_after_redaction_lengthens_it_never_splitting_a_character() {
        // 491 UTF-16 units as the hook wrote it; this run's redaction makes each "#" ten units long.
        let written = format!("{} {}", "#".repeat(10), "\u{1F600}".repeat(240));
        assert_eq!(length(&written), 491);
        local(async {
            let expanding = |options: &mut HookToolGateOptions| options.context = context(replacing("#"));
            let run = move |_: &HookCommandRequest| Ok(noting(written.clone()));
            let made = try_gate(Fixture::new(), vec![request("wide")], run, expanding).unwrap();
            made.asked().await;
            let note = made.note().unwrap().notes.unwrap().remove(0).note;
            // 101 units of redacted text, then 199 whole pairs: one more would be 501.
            assert_eq!(note, format!("{} {}", "[REDACTED]".repeat(10), "\u{1F600}".repeat(199)));
            assert_eq!(length(&note), 499);
        });
    }

    /// `hook-ask-notes-schema-2251.test.ts` (packages/cli): the app reads the notes of one ask as one group,
    /// so one that did not fit would hide the others.
    #[test]
    fn the_protocol_takes_every_note_the_redacted_and_the_wide_one_among_them() {
        local(async {
            let noted = |request: &HookCommandRequest| {
                noting(match request.hook_id.as_str() {
                    "plain" => "Prod access needs a ticket".to_owned(),
                    "lengthened" => format!("{} {}", "#".repeat(10), "\u{1F600}".repeat(240)),
                    _ => "\u{1F600}".repeat(250),
                })
            };
            let hooks = ["plain", "lengthened", "wide"].map(request).to_vec();
            let expanding = |options: &mut HookToolGateOptions| options.context = context(replacing("#"));
            let made = try_gate(Fixture::new(), hooks, move |request| Ok(noted(request)), expanding).unwrap();
            assert_eq!(made.asked().await, continued());
            let notes = made.note().unwrap().notes.unwrap();
            let ids: Vec<&str> = notes.iter().map(|note| note.hook_id.as_str()).collect();
            assert_eq!(ids, ["plain", "lengthened", "wide"]);
            let lengths: Vec<i64> = notes.iter().map(|note| length(&note.note)).collect();
            assert_eq!(lengths, [26, 499, 500]);
            assert!(HOOK_ASK_NOTES_SCHEMA.accepts(&json!({ "notes": to_value(&notes) })));
        });
    }

    #[test]
    fn a_deny_carries_no_note_and_a_blank_note_is_none() {
        local(async {
            let denied = gate(vec![request("no")], |_| HookCommandResult {
                note: Some("never shown".to_owned()),
                ..decided(Outcome::Blocked, Decision::Deny)
            });
            denied.asked().await;
            assert_eq!(denied.note(), None);
            let blank = gate(vec![request("blank")], |_| noting("   "));
            blank.asked().await;
            assert_eq!(blank.note(), None);
        });
    }

    #[test]
    fn keeps_a_tool_pre_asks_hooks_beside_a_permission_request_note_for_the_same_call() {
        local(async {
            let made = gate(vec![pre("review"), request("explain")], |request| {
                match request.hook_id.as_str() {
                    "review" => ask(),
                    _ => noting("Ask the on-call"),
                }
            });
            assert_eq!(made.tool_pre().await.decision, ToolHookDecision::Ask);
            made.asked().await;
            let note = ToolHookAskNote {
                hooks: Some(vec![card_hook("review")]),
                notes: Some(vec![card_note("explain", "Ask the on-call")]),
            };
            assert_eq!(made.note(), Some(note));
        });
    }
}
