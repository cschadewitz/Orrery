//! Command steps (#1180).

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, ErrorCode, OrreryError, Promise, Result};
use orrery_contracts::agents::{
    AgentSession, AgentSpec, CommandOptions, CommandResult, JudgeKinds, PermissionInfo, PlainRuleJudgeInput,
    PlainRuleJudgeOutcome, PlainRuleOutcome, PlainRuleVerdict, TrustedCommandExecutor, TrustedCommandGrant,
    TrustedCommandOutput, TurnContext,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_config_fixture::write_sandbox;
use crate::codex_session_fixture::*;
use crate::start::start;

fn policy() -> AgentSpec {
    with_policy(json!({
        "rules": [
            { "match": { "kind": "execute", "titlePattern": "^make test$" }, "decision": "allow" },
            { "match": { "kind": "execute", "titlePattern": "^rm " }, "decision": "deny" },
        ],
        "default": "ask",
    }))
}

fn exited(code: i64, stdout: &str) -> Value {
    json!({ "exitCode": code, "stdout": stdout, "stderr": "" })
}

/// A Codex whose command/exec answers `answer`.
fn executing(answer: Value) -> Answers {
    base().with("command/exec", answer)
}

/// A Codex that holds each command/exec, and calls `after` with it once told to terminate it.
fn holding(after: impl Fn(&Proc, &Value) + 'static) -> Answers {
    let pending: Rc<RefCell<Option<Value>>> = Rc::default();
    let (held, after) = (pending.clone(), Rc::new(after));
    base()
        .on("command/exec", move |request, _| {
            *held.borrow_mut() = Some(request.clone());
            None
        })
        .on("command/exec/terminate", move |_, peer| {
            if let Some(request) = pending.borrow_mut().take() {
                let (peer, after) = (peer.clone(), after.clone());
                later(move || after(&peer, &request));
            }
            Some(json!({}))
        })
}

/// [`holding`], where a terminated command ends as one that got the signal.
fn terminating() -> Answers {
    holding(|peer, request| peer.answer(request, exited(143, "")))
}

/// Run `argv` without waiting for it.
fn running(session: &Rc<dyn AgentSession>, argv: &[&str], options: CommandOptions) -> Promise<Result<CommandResult>> {
    let session = session.clone();
    let argv: Vec<String> = argv.iter().map(|&arg| arg.to_owned()).collect();
    start(async move {
        session
            .command_runner()
            .expect("a runner")
            .run_command(&argv, options)
            .await
    })
}

async fn run(session: &Rc<dyn AgentSession>, argv: &[&str]) -> Result<CommandResult> {
    running(session, argv, CommandOptions::default()).await
}

/// The decision a command was denied with.
#[track_caller]
fn denied(result: Result<CommandResult>) -> String {
    match result.unwrap() {
        CommandResult::Denied { decision, .. } => decision,
        ran @ CommandResult::Ran { .. } => panic!("the command ran: {ran:?}"),
    }
}

/// The exit code and output of a command that ran.
#[track_caller]
fn ran(result: Result<CommandResult>) -> (i64, String, String) {
    match result.unwrap() {
        CommandResult::Ran {
            exit_code,
            stdout,
            stderr,
            ..
        } => (exit_code, stdout, stderr),
        denied @ CommandResult::Denied { .. } => panic!("the command did not run: {denied:?}"),
    }
}

/// The titles a person was asked about.
fn titles(person: &Person) -> Vec<Value> {
    let asked = person.asked.all();
    asked.iter().map(|asked| asked["toolCall"]["title"].clone()).collect()
}

#[test]
fn runs_an_allowed_command_with_command_exec_in_the_sandbox_orrery_checked_and_returns_its_output() {
    local(async {
        let s = scripted(executing(exited(0, "ok\n")));
        let decisions: Seen<PermissionInfo> = Seen::new();
        let seen = decisions.clone();
        let session = open(&s, |o| {
            o.agent = policy();
            o.on_permission = Some(Rc::new(move |info| seen.push(info)));
        })
        .await
        .unwrap();
        let options = CommandOptions {
            timeout_ms: Some(5_000),
            ..CommandOptions::default()
        };
        assert_eq!(
            ran(running(&session, &["make", "test"], options).await),
            (0, "ok\n".to_owned(), String::new())
        );
        let sent = s.peer().params("command/exec");
        assert_has(
            &sent,
            json!({
                "command": ["make", "test"],
                "cwd": cwd(),
                "sandboxPolicy": write_sandbox(),
                "outputBytesCap": 1024 * 1024,
                "timeoutMs": 5000,
            }),
        );
        assert!(sent["processId"].as_str().unwrap().starts_with("orrery-"));
        assert!(!s.peer().was_sent("turn/start"));
        let decisions = decisions.all();
        let said: Vec<_> = decisions
            .iter()
            .map(|d| (d.title.as_str(), d.decision.as_str()))
            .collect();
        assert_eq!(said, [("make test", "allow")]);
        session.close().await.unwrap();
    });
}

#[test]
fn sends_nothing_for_a_command_a_rule_denies_a_person_declines_or_nobody_can_be_asked_about() {
    local(async {
        let s = scripted(executing(exited(0, "")));
        let person = Person::new();
        let session = open(&s, |o| {
            o.agent = policy();
            o.ask_permission = person.says("decline");
        })
        .await
        .unwrap();
        assert_eq!(denied(run(&session, &["rm", "-rf", "src"]).await), "deny");
        denied(run(&session, &["touch", "it's here"]).await);
        assert_eq!(titles(&person), [json!(r"touch 'it'\''s here'")]);
        session.close().await.unwrap();

        let quiet = scripted(executing(exited(0, "")));
        let unasked = open(&quiet, |o| o.agent = policy()).await.unwrap();
        assert_eq!(denied(run(&unasked, &["touch", "x"]).await), "ask:no-answerer");
        unasked.close().await.unwrap();
        assert!(!s.peer().was_sent("command/exec"));
        assert!(!quiet.peer().was_sent("command/exec"));
    });
}

// a trusted step's grant (#1852)

fn turn_of(run_id: &str) -> Option<Rc<TurnContext>> {
    Some(Rc::new(TurnContext {
        run_id: run_id.to_owned(),
        step_run_id: "step_1".to_owned(),
        delegation_id: "step_1".to_owned(),
        node_id: "verify".to_owned(),
        attempt: 1,
        follow_up: 0,
        task: "command: pnpm test".to_owned(),
        ..TurnContext::default()
    }))
}

struct Grant {
    argv: Vec<String>,
    /// What confirming it says; `None` cannot tell.
    holds: Option<bool>,
    runner: Option<Rc<Runner>>,
}

/// Where a grant has its command run: what it was called with, and how that ends.
struct Runner {
    calls: Seen<Option<i64>>,
    ends: Result<TrustedCommandOutput>,
}

impl Runner {
    fn new(ends: Result<TrustedCommandOutput>) -> Rc<Self> {
        Rc::new(Runner {
            calls: Seen::new(),
            ends,
        })
    }
}

fn output(exit_code: i64, stdout: &str, stderr: &str) -> TrustedCommandOutput {
    TrustedCommandOutput {
        exit_code,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

fn grant(argv: &[&str]) -> Grant {
    Grant {
        argv: argv.iter().map(|&arg| arg.to_owned()).collect(),
        holds: Some(true),
        runner: None,
    }
}

impl Grant {
    fn that_holds(self, holds: Option<bool>) -> Self {
        Grant { holds, ..self }
    }

    fn run_by(self, runner: &Rc<Runner>) -> Self {
        Grant {
            runner: Some(runner.clone()),
            ..self
        }
    }
}

#[async_trait(?Send)]
impl TrustedCommandGrant for Grant {
    fn run_id(&self) -> &str {
        "run_1"
    }

    fn argv(&self) -> &[String] {
        &self.argv
    }

    fn source(&self) -> &str {
        "feedback-trigger:fb_1@4"
    }

    async fn confirm(&self) -> Result<bool> {
        let unreadable = || OrreryError::new(ErrorCode::Internal, "binding unreadable");
        self.holds.ok_or_else(unreadable)
    }

    fn executor(&self) -> Option<&dyn TrustedCommandExecutor> {
        self.runner.as_deref().map(|runner| runner as _)
    }
}

#[async_trait(?Send)]
impl TrustedCommandExecutor for Runner {
    async fn run(&self, _signal: Option<AbortSignal>, timeout_ms: Option<i64>) -> Result<TrustedCommandOutput> {
        self.calls.push(timeout_ms);
        self.ends.clone()
    }
}

/// Run `argv` for the run `run_id`, under `grant`.
async fn granted(session: &Rc<dyn AgentSession>, argv: &[&str], run_id: &str, grant: Grant) -> Result<CommandResult> {
    let options = CommandOptions {
        turn: turn_of(run_id),
        timeout_ms: Some(5_000),
        trusted_step: Some(Rc::new(grant)),
        ..CommandOptions::default()
    };
    running(session, argv, options).await
}

const TEST: &[&str] = &["pnpm", "test"];

#[test]
fn a_grant_runs_exactly_the_granted_argv_in_the_granted_run_with_no_allow_rule_and_nobody_asked() {
    local(async {
        let s = scripted(executing(exited(0, "")));
        let decisions: Seen<String> = Seen::new();
        let (seen, person) = (decisions.clone(), Person::new());
        let session = open(&s, |o| {
            o.agent = policy();
            o.on_permission = Some(Rc::new(move |info| seen.push(info.decision)));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        assert_eq!(ran(granted(&session, TEST, "run_1", grant(TEST)).await).0, 0);
        assert!(person.asked.is_empty());
        assert_eq!(decisions.last(), "allow:trusted-step:feedback-trigger:fb_1@4");
        session.close().await.unwrap();
    });
}

#[test]
fn a_grant_is_refused_for_another_run_another_argv_once_it_no_longer_holds_and_for_anything_a_rule_denies() {
    const REFUSED: &str = "trusted-step:refused";
    local(async {
        let s = scripted(executing(exited(0, "")));
        let person = Person::new();
        let session = open(&s, |o| {
            o.agent = policy();
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        assert_eq!(denied(granted(&session, TEST, "run_2", grant(TEST)).await), REFUSED);
        // No turn: no run to match.
        let no_turn = CommandOptions {
            trusted_step: Some(Rc::new(grant(TEST))),
            ..CommandOptions::default()
        };
        assert_eq!(denied(running(&session, TEST, no_turn).await), REFUSED);
        for argv in [&["pnpm", "test", "--", "-u"][..], &["pnpm"]] {
            assert_eq!(denied(granted(&session, argv, "run_1", grant(TEST)).await), REFUSED);
        }
        for holds in [Some(false), None] {
            let grant = grant(TEST).that_holds(holds);
            assert_eq!(denied(granted(&session, TEST, "run_1", grant).await), REFUSED);
        }
        // A deny still wins over a grant.
        let remove = &["rm", "-rf", "src"];
        assert_eq!(denied(granted(&session, remove, "run_1", grant(remove)).await), "deny");
        assert!(!s.peer().was_sent("command/exec"));
        session.close().await.unwrap();
    });
}

#[test]
fn an_allowed_command_runs_with_the_grants_runner_not_command_exec() {
    // #2150
    local(async {
        let s = scripted(executing(exited(0, "codex")));
        let session = open(&s, |o| o.agent = policy()).await.unwrap();
        let runner = Runner::new(Ok(output(3, "bound", "e")));
        let done = granted(&session, TEST, "run_1", grant(TEST).run_by(&runner)).await;
        assert_eq!(ran(done), (3, "bound".to_owned(), "e".to_owned()));
        assert_eq!(runner.calls.all(), [Some(5_000)]);
        assert!(!s.peer().was_sent("command/exec"));
        session.close().await.unwrap();
    });
}

#[test]
fn never_calls_the_runner_of_a_command_that_is_not_allowed_and_passes_on_a_runners_stop() {
    local(async {
        let s = scripted(executing(exited(0, "")));
        let session = open(&s, |o| o.agent = policy()).await.unwrap();
        let runner = Runner::new(Ok(output(0, "", "")));
        let lapsed = grant(TEST).that_holds(Some(false)).run_by(&runner);
        assert_eq!(
            denied(granted(&session, TEST, "run_1", lapsed).await),
            "trusted-step:refused"
        );
        let remove = &["rm", "-rf", "src"];
        let removal = grant(remove).run_by(&runner);
        assert_eq!(denied(granted(&session, remove, "run_1", removal).await), "deny");
        assert!(runner.calls.is_empty());
        let stopped = OrreryError::new(ErrorCode::Cancelled, "stopped").with_details(json!({ "cancel": "confirmed" }));
        let stops = Runner::new(Err(stopped));
        let failed = failure(granted(&session, TEST, "run_1", grant(TEST).run_by(&stops)).await);
        assert_eq!(
            error_json(&failed),
            json!({ "code": "CANCELLED", "message": "stopped", "details": { "cancel": "confirmed" } })
        );
        // The session is still usable: the runner said the command ended.
        ran(granted(&session, TEST, "run_1", grant(TEST).run_by(&runner)).await);
        assert!(!s.peer().was_sent("command/exec"));
        session.close().await.unwrap();
    });
}

/// Start `make test`, stopped by the controller this returns.
async fn stoppable(session: &Rc<dyn AgentSession>, peer: &Proc) -> (AbortController, Promise<Result<CommandResult>>) {
    let stop = AbortController::new();
    let options = CommandOptions {
        signal: Some(stop.signal()),
        ..CommandOptions::default()
    };
    let running = running(session, &["make", "test"], options);
    until(|| peer.was_sent("command/exec")).await;
    (stop, running)
}

#[test]
fn terminates_a_command_the_step_stops_and_takes_no_prompt_while_one_runs() {
    local(async {
        let s = scripted(terminating());
        let session = open(&s, |o| o.agent = policy()).await.unwrap();
        let updates = Updates::of(&session);
        let (stop, running) = stoppable(&session, &s.peer()).await;
        assert_fails(prompt(&session, "go").await, json!({ "code": "RUN_STATE" }));
        assert_fails(run(&session, &["make", "test"]).await, json!({ "code": "RUN_STATE" }));
        // Nor is the thread rewound under it (#1175).
        let rewind = session.conversation_rewind().unwrap().rewind_conversation(None).await;
        assert_fails(rewind, json!({ "code": "RUN_STATE" }));
        assert!(!s.peer().was_sent("thread/revert"));
        stop.abort("stopped");
        assert_fails(
            running.await,
            json!({ "code": "CANCELLED", "details": { "cancel": "confirmed" } }),
        );
        find(
            &updates.all(),
            json!({ "sessionUpdate": "tool_call_update", "rawOutput": { "stopped": "confirmed" } }),
        );
        let process_id = s.peer().params("command/exec")["processId"].clone();
        assert_eq!(
            s.peer().params("command/exec/terminate"),
            json!({ "processId": process_id })
        );
        session.close().await.unwrap();
    });
}

/// A stopped command that may still run ends the session with it.
async fn assert_stopped_unconfirmed(codex: Answers, grace_ms: u64) {
    let s = scripted(codex);
    let session = open(&s, |o| {
        o.agent = policy();
        o.cancel_grace_ms = Some(grace_ms);
    })
    .await
    .unwrap();
    let (stop, running) = stoppable(&session, &s.peer()).await;
    stop.abort("stopped");
    let failed = failure(running.await);
    assert_contains(failed.message(), "may still be running");
    assert_has(
        &error_json(&failed),
        json!({
            "code": "CANCELLED",
            "details": { "cancel": "unconfirmed", "reason": "codex-cancel-unconfirmed" },
        }),
    );
    assert_fails(
        run(&session, &["make", "test"]).await,
        json!({ "code": "AGENT_TRANSPORT" }),
    );
    assert_eq!(s.peer().count("command/exec"), 1);
    session.close().await.unwrap();
}

#[test]
fn stops_the_session_when_a_stopped_command_is_not_reported_ended_within_the_cancel_grace() {
    local(assert_stopped_unconfirmed(holding(|_, _| {}), 50));
}

#[test]
fn stops_the_session_when_the_answer_after_a_terminate_is_not_codexs_final_result() {
    // #1180 review
    local(async {
        assert_stopped_unconfirmed(holding(|peer, request| peer.refuse(request, -32603, "lost")), 200).await;
        let odd = holding(|peer, request| peer.answer(request, json!({ "exitCode": "143" })));
        assert_stopped_unconfirmed(odd, 200).await;
    });
}

/// How `make lint` goes under `permissions`, a person answering `answer`: the result, each decision
/// recorded, and what the person was asked.
async fn lint(permissions: Value, answer: Option<&'static str>) -> (CommandResult, Vec<String>, Vec<Value>, bool) {
    let s = scripted(executing(exited(0, "")));
    let decisions: Seen<String> = Seen::new();
    let (seen, person) = (decisions.clone(), Person::new());
    let session = open(&s, |o| {
        o.agent = with_policy(permissions);
        o.on_permission = Some(Rc::new(move |info| seen.push(info.decision)));
        o.ask_permission = answer.and_then(|answer| person.says(answer));
    })
    .await
    .unwrap();
    let result = run(&session, &["make", "lint"]).await.unwrap();
    session.close().await.unwrap();
    (
        result,
        decisions.all(),
        titles(&person),
        s.peer().was_sent("command/exec"),
    )
}

#[test]
fn runs_a_command_only_on_an_explicit_allow_a_default_allow_alone_is_not_one() {
    // #1180 review
    local(async {
        let asked = [json!("make lint")];
        // The policy's fallthrough allows it: with nobody to ask, it does not run.
        let (result, decisions, _, sent) = lint(json!({ "default": "allow" }), None).await;
        assert_eq!(denied(Ok(result)), "allow:not-explicit");
        assert_eq!(decisions, ["allow", "allow:not-explicit"]);
        assert!(!sent);
        // ... and with a person to ask, the person decides it.
        let (result, _, titles, sent) = lint(json!({ "default": "allow" }), Some("decline")).await;
        assert_eq!(denied(Ok(result)), "ask:reject_once");
        assert_eq!(titles, asked);
        assert!(!sent);
        let (result, decisions, _, sent) = lint(json!({ "default": "allow" }), Some("accept")).await;
        ran(Ok(result));
        assert_eq!(decisions, ["allow", "ask:allow_once"]);
        assert!(sent);
        // An explicit rule a person wrote allows it, and nobody is asked.
        let exactly = json!({ "match": { "kind": "execute", "titlePattern": "^make lint$" }, "decision": "allow" });
        let explicit = json!({ "default": "ask", "rules": [exactly] });
        let (result, decisions, titles, sent) = lint(explicit, Some("decline")).await;
        ran(Ok(result));
        assert_eq!(decisions, ["allow"]);
        assert!(titles.is_empty());
        assert!(sent);
        // A deny wins over a later allow.
        let any = json!({ "match": { "kind": "execute", "titlePattern": "^make" }, "decision": "deny" });
        let overruled = json!({ "default": "allow", "rules": [any, exactly] });
        let (result, _, titles, sent) = lint(overruled, Some("accept")).await;
        assert_eq!(denied(Ok(result)), "deny");
        assert!(titles.is_empty());
        assert!(!sent);
    });
}

#[test]
fn never_runs_a_command_on_a_judges_recommendation_alone() {
    // #1180 review
    local(async {
        let asked: Seen<PlainRuleJudgeInput> = Seen::new();
        let judge = judging(&asked, |_| PlainRuleJudgeOutcome {
            outcome: PlainRuleOutcome::Advise,
            verdict: PlainRuleVerdict::Covered,
            rule_id: None,
            rule_revision: None,
            reason_code: None,
            verdicts: Vec::new(),
            judge_config_ref: "test-judge".to_owned(),
        });
        let s = scripted(executing(exited(0, "")));
        let session = open(&s, |o| {
            let linters = json!({ "criterion": "Running the project's linters." });
            o.agent = with_policy(json!({
                "default": "ask",
                "rules": [{ "match": { "kind": "execute" }, "judge": linters }],
            }));
            o.judge_permission = judge.clone();
            o.judge_kinds = JudgeKinds {
                command: judge,
                ..JudgeKinds::default()
            };
        })
        .await
        .unwrap();
        assert_eq!(denied(run(&session, &["make", "lint"]).await), "ask:no-answerer");
        assert!(!asked.is_empty());
        assert!(!s.peer().was_sent("command/exec"));
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_an_empty_command() {
    local(async {
        let s = scripted(executing(exited(0, "")));
        let session = open(&s, |o| o.agent = policy()).await.unwrap();
        for argv in [&[][..], &[""]] {
            assert_fails(run(&session, argv).await, json!({ "code": "NOT_SUPPORTED" }));
        }
        session.close().await.unwrap();
    });
}
