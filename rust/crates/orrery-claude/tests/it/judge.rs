//! The plain-language rule judge on the Claude Agent SDK route (#1146, #1147, #1151, #1152): what it may say
//! about Claude's asks, and that it never answers one on its own where it only advises. From
//! packages/agents/test/claude-sdk-judge-1146.test.ts.
//!
//! The stand-in's `call` script makes one tool use the way Claude Code does (hook first, then its own ask) and
//! reports the hook's decision and the permission answer. The judge is a fake.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::json;
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::agents::{
    AgentSession, JudgeKinds, JudgePermission, JudgedDecision, PromptOptions, ProtectedPaths, TurnContext,
    TurnDeliverable,
};
use orrery_model::permission::JudgedKind;
use orrery_testkit::until;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::{FakeJudge, Says, Seen, prepared};
use crate::stand::{Heard, Stand, stand};
use crate::support::agent;

struct Opened {
    session: Rc<dyn AgentSession>,
    seen: Rc<Seen>,
}

/// A session in `ws` under these rules, whose person refuses whatever is asked.
async fn open(s: &Stand, rules: Value, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Opened {
    let seen = Rc::new(Seen::default());
    s.dir.write("ws/docs/a.md", "before\n");
    let session = s.open_with(&[], |o| {
        let permissions = json!({ "default": "ask", "rules": rules });
        o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": permissions }));
        o.cwd = s.dir.join("ws");
        // As the command line binds them: the target check needs to know Orrery's own files.
        o.protected_paths = Some(ProtectedPaths {
            no_access: vec![s.dir.join("orrery")],
            ..ProtectedPaths::default()
        });
        o.ask_permission = seen.people(Some("reject"));
        o.on_permission = seen.log();
        change(o);
    });
    let session = session.await;
    Opened { session, seen }
}

/// A session with a judge prepared, and these classes on.
async fn judged(s: &Stand, rules: Value, kinds: JudgeKinds) -> Opened {
    open(s, rules, |o| {
        o.judge_permission = prepared();
        o.judge_kinds = kinds;
    })
    .await
}

impl Opened {
    /// One tool use of Claude's: whether it ran, and what the hook and the ask answered.
    async fn call(&self, call: Value) -> Value {
        self.call_in(call, None).await
    }

    async fn call_in(&self, call: Value, turn: Option<TurnContext>) -> Value {
        let heard = Heard::of(&self.session);
        let options = PromptOptions {
            turn: turn.map(Rc::new),
            ..PromptOptions::default()
        };
        self.session
            .prompt(format!("call {call}").into(), options)
            .await
            .unwrap();
        heard.last_json()
    }
}

/// The hook sent the call to Claude's ask, and the person's no stood there.
#[track_caller]
fn declined(result: &Value) {
    assert_eq!(result["answer"]["hook"], "ask", "{result}");
    assert_eq!(result["answer"]["behavior"], "deny", "{result}");
}

/// The judge's class, its verdict, and whether it only advises.
fn said(advice: &JudgedDecision) -> (Option<JudgedKind>, &str, bool) {
    (advice.kind, &advice.verdict, advice.advisory)
}

fn edit_rule() -> Value {
    json!({ "match": { "kind": "edit", "pathPrefix": "docs" }, "judge": { "criterion": "Editing the docs." } })
}

fn command_rule() -> Value {
    json!({ "match": { "kind": "execute", "command": "git *" }, "judge": { "criterion": "Read-only git." } })
}

fn edits(judge: Option<JudgePermission>) -> JudgeKinds {
    JudgeKinds {
        edit: judge,
        ..JudgeKinds::default()
    }
}

fn commands(judge: Option<JudgePermission>) -> JudgeKinds {
    JudgeKinds {
        command: judge,
        ..JudgeKinds::default()
    }
}

fn edit(s: &Stand) -> Value {
    let input = json!({ "file_path": s.dir.join("ws/docs/a.md"), "old_string": "before", "new_string": "after" });
    json!({ "name": "Edit", "input": input })
}

fn bash(command: &str) -> Value {
    json!({ "name": "Bash", "input": { "command": command } })
}

fn read(s: &Stand) -> Value {
    json!({ "name": "Read", "input": { "file_path": s.dir.join("ws/docs/a.md") }, "asks": true })
}

#[test]
fn shows_an_edit_judges_verdict_with_the_ask_and_the_person_still_answers() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let opened = judged(s, json!([edit_rule()]), edits(judge.permission())).await;
        // The person declined: the judge's covered verdict decided nothing.
        declined(&opened.call(edit(s)).await);
        let advice = opened.seen.only_advice();
        assert_eq!(said(&advice), (Some(JudgedKind::Edit), "covered", true));
        assert_eq!(advice.reason_code.as_deref(), Some("matches-criterion"));
        // Orrery's own words and the verified workspace-relative path: never the agent's text.
        let shown = judge.first();
        assert_eq!((&*shown.action.kind, &*shown.action.title), ("edit", "Write docs/a.md"));
        assert_eq!(shown.action.locations, ["docs/a.md"]);
        assert!(!format!("{shown:?}").contains("after"), "{shown:?}");
        assert_eq!(opened.seen.decisions(), ["judged:advisory", "ask:reject_once"]);
        let rule = opened.seen.infos()[0].rule.clone();
        let recorded = rule.and_then(|rule| rule.judge).expect("what the judge said");
        assert_eq!((recorded.kind, recorded.advisory), (Some(JudgedKind::Edit), Some(true)));
        assert_eq!(recorded.verdict, "covered");
    });
}

#[test]
fn shows_a_command_judges_verdict_with_the_ask_and_never_allows_the_command() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Advise);
        let opened = judged(s, json!([command_rule()]), commands(judge.permission())).await;
        declined(&opened.call(bash("git status")).await);
        let advice = opened.seen.only_advice();
        assert_eq!(said(&advice), (Some(JudgedKind::Command), "covered", true));
        let action = judge.first().action;
        assert_eq!((&*action.kind, &*action.title), ("execute", "Run a command"));
        assert_eq!(action.command.as_deref(), Some("git status"));
    });
}

#[test]
fn asks_nothing_of_a_judge_for_a_class_that_is_off_or_with_no_judge_at_all() {
    stand(async |s| {
        let reads = FakeJudge::new(Says::Allow);
        let off = open(s, json!([edit_rule(), command_rule()]), |o| {
            o.judge_permission = reads.permission();
        });
        let off = off.await;
        off.call(edit(s)).await;
        off.call(bash("git status")).await;
        assert_eq!(reads.calls(), 0);
        assert_eq!(off.seen.advice(), [None, None]);

        let none = open(s, json!([edit_rule()]), |o| o.judge_kinds = edits(prepared())).await;
        none.call(edit(s)).await;
        assert_eq!(none.seen.advice(), [None]);
    });
}

#[test]
fn keeps_the_lane_closed_under_a_typed_ask_rule_and_never_sends_a_call_that_holds_a_session_secret() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let ask = json!({ "match": { "kind": "edit", "pathPrefix": "docs" }, "decision": "ask" });
        let restricted = judged(s, json!([edit_rule(), ask]), edits(judge.permission())).await;
        restricted.call(edit(s)).await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(restricted.seen.only_advice().verdict, "hard-boundary");

        let judge = FakeJudge::new(Says::Advise);
        let secret = open(s, json!([command_rule()]), |o| {
            o.judge_permission = prepared();
            o.judge_kinds = commands(judge.permission());
            o.secret_values = vec!["hunter2-token".into()];
        });
        let secret = secret.await;
        secret.call(bash("git push https://hunter2-token@example.com")).await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(secret.seen.only_advice().verdict, "outside-envelope");
    });
}

fn network_rule() -> Value {
    json!({
        "match": { "kind": "fetch" },
        "network": { "hosts": ["docs.example.com"] },
        "judge": { "criterion": "Reading public documentation." },
    })
}

fn network(judge: Option<JudgePermission>) -> JudgeKinds {
    JudgeKinds {
        network: judge,
        ..JudgeKinds::default()
    }
}

fn fetch(url: &str) -> Value {
    json!({ "name": "WebFetch", "input": { "url": url, "prompt": "summarize" }, "asks": true })
}

#[test]
fn shows_a_covered_fetch_as_advice_only_even_when_claude_would_let_it_through() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let opened = judged(s, json!([network_rule()]), network(judge.permission())).await;
        // A verdict about a host bounds neither what the URL sends nor where a redirect leads: the hook asks, and
        // the person (who declines here) decides, told what the judge said.
        declined(&opened.call(fetch("https://Docs.Example.com/guide?q=1")).await);
        let advice = opened.seen.only_advice();
        assert_eq!(said(&advice), (Some(JudgedKind::Network), "covered", true));
        // The judge sees the host and protocol Orrery read, never the path, the query or Claude's prompt.
        let shown = judge.first();
        assert_eq!(shown.action.kind, "fetch");
        let network = shown.action.network.as_ref().expect("a host");
        assert_eq!((&*network.host, &*network.protocol), ("docs.example.com", "https"));
        let all = format!("{shown:?}");
        for unseen in ["guide", "q=1", "summarize"] {
            assert!(!all.contains(unseen), "{unseen} in {all}");
        }
        // Claude would have let it through by itself: Orrery's hook still asks, so a person decides.
        let mut quiet = fetch("https://docs.example.com/other");
        quiet["asks"] = json!(false);
        let quiet = opened.call(quiet).await;
        declined(&quiet);
        assert_ne!(quiet["ran"], "ran");
        assert_eq!(judge.calls(), 2);
        let decisions = opened.seen.decisions();
        assert!(!decisions.iter().any(|decision| decision == "judged"), "{decisions:?}");
        assert_eq!(
            decisions
                .iter()
                .filter(|decision| *decision == "judged:advisory")
                .count(),
            2
        );
    });
}

#[test]
fn asks_the_person_with_the_judges_note_when_it_does_not_recommend_the_fetch() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::NoMatch);
        let opened = judged(s, json!([network_rule()]), network(judge.permission())).await;
        declined(&opened.call(fetch("https://docs.example.com/x")).await);
        let advice = opened.seen.only_advice();
        assert_eq!(
            (advice.kind, &*advice.verdict),
            (Some(JudgedKind::Network), "not-covered")
        );
    });
}

#[test]
fn keeps_an_explicit_typed_ask_rule_a_persons() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let ask = json!({ "match": { "kind": "fetch", "titlePattern": "^Fetch https://docs" }, "decision": "ask" });
        let opened = judged(s, json!([network_rule(), ask]), network(judge.permission())).await;
        declined(&opened.call(fetch("https://docs.example.com/x")).await);
        assert_eq!(judge.calls(), 0);
        let advice = opened.seen.only_advice();
        assert_eq!(
            (advice.kind, &*advice.verdict),
            (Some(JudgedKind::Network), "hard-boundary")
        );
    });
}

#[test]
fn asks_no_judge_about_another_host_another_scheme_a_web_search_or_with_the_class_off() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let on = judged(s, json!([network_rule()]), network(judge.permission())).await;
        on.call(fetch("https://evil.example.net/x")).await;
        on.call(fetch("ftp://docs.example.com/x")).await;
        on.call(json!({ "name": "WebSearch", "input": { "query": "docs" }, "asks": true }))
            .await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(on.seen.asked().len(), 3);

        let reads = FakeJudge::new(Says::Allow);
        let off = open(s, json!([network_rule()]), |o| o.judge_permission = reads.permission()).await;
        declined(&off.call(fetch("https://docs.example.com/x")).await);
        assert_eq!(reads.calls(), 0);
    });
}

#[test]
fn never_sends_a_url_host_that_is_a_session_secret() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let mut any_host = network_rule();
        any_host["network"] = json!({});
        let opened = open(s, json!([any_host]), |o| {
            o.judge_permission = prepared();
            o.judge_kinds = network(judge.permission());
            o.secret_values = vec!["secret-tenant".into()];
        });
        let opened = opened.await;
        opened.call(fetch("https://secret-tenant.example.com/x")).await;
        assert_eq!(judge.calls(), 0);
        let advice = opened.seen.only_advice();
        assert_eq!(
            (advice.kind, &*advice.verdict),
            (Some(JudgedKind::Network), "outside-envelope")
        );
    });
}

fn plan_rule() -> Value {
    json!({ "match": {}, "advice": "plans", "judge": { "criterion": "The plan does what the task asks." } })
}

fn outside_rule() -> Value {
    json!({ "match": {}, "advice": "outsidePaths", "judge": { "criterion": "Reading system config is fine." } })
}

fn plans(judge: Option<JudgePermission>) -> JudgeKinds {
    JudgeKinds {
        plan: judge,
        ..JudgeKinds::default()
    }
}

fn outside_paths(judge: Option<JudgePermission>) -> JudgeKinds {
    JudgeKinds {
        outside_path: judge,
        ..JudgeKinds::default()
    }
}

/// The first turn of a workflow step with this task.
fn step(task: &str) -> TurnContext {
    TurnContext {
        run_id: "r".into(),
        step_run_id: "s".into(),
        delegation_id: "s".into(),
        node_id: "n".into(),
        attempt: 1,
        follow_up: 0,
        task: task.into(),
        sensitive: false,
        protected_values: None,
        deliverables: Vec::new(),
        collaboration: None,
    }
}

/// The same, of a task that holds `value`, which the run keeps protected.
fn protected_step(task: &str, value: &str) -> TurnContext {
    TurnContext {
        sensitive: true,
        protected_values: Some(vec![value.into()]),
        ..step(task)
    }
}

fn report(s: &Stand) -> TurnDeliverable {
    TurnDeliverable {
        kind: "file".into(),
        name: Some("report".into()),
        path: s.dir.join("ws/out/report.md"),
        required: true,
        media_type: None,
    }
}

fn exit_plan(plan: &str) -> Value {
    json!({ "name": "ExitPlanMode", "input": { "plan": plan }, "asks": true })
}

#[test]
fn shows_plan_advice_built_from_the_steps_task_and_required_deliverables_and_never_approves_the_plan() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Advise);
        let opened = judged(s, json!([plan_rule()]), plans(judge.permission())).await;
        let notes = TurnDeliverable {
            kind: "file".into(),
            name: None,
            path: s.dir.join("ws/notes.md"),
            required: false,
            media_type: None,
        };
        let turn = TurnContext {
            deliverables: vec![report(s), notes],
            ..step("Fix the login bug")
        };
        let answered = opened.call_in(exit_plan("1. Fix it"), Some(turn)).await;
        assert_eq!(answered["answer"]["behavior"], "deny");
        let advice = opened.seen.only_advice();
        assert_eq!(said(&advice), (Some(JudgedKind::Plan), "covered", true));
        assert_eq!(judge.first().action.kind, "plan");
        let evidence = json!({
            "task": "Fix the login bug",
            "deliverables": [{ "kind": "file", "name": "report", "path": "out/report.md" }],
            "plan": "1. Fix it",
        });
        assert_eq!(judge.evidence(), ("plan".to_owned(), evidence));
    });
}

#[test]
fn shows_no_plan_advice_for_a_turn_whose_task_holds_a_protected_value() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Advise);
        let opened = judged(s, json!([plan_rule()]), plans(judge.permission())).await;
        let value = "PROTECTED-plan-synthetic";
        let turn = protected_step(&format!("Rotate {value}"), value);
        opened.call_in(exit_plan("1. Use it"), Some(turn)).await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(opened.seen.advice(), [None]);
    });
}

#[test]
fn shows_advice_on_an_ask_to_reach_a_path_outside_the_workspace_with_what_claude_suggests_adding() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Advise);
        let opened = judged(s, json!([outside_rule()]), outside_paths(judge.permission())).await;
        let suggested = json!([{ "type": "addDirectories", "directories": ["/etc"], "destination": "session" }]);
        let call = json!({
            "name": "Read",
            "input": { "file_path": "/etc/hostname" },
            "asks": true,
            "extra": { "blocked_path": "/etc/hostname", "permission_suggestions": suggested },
        });
        assert_eq!(opened.call(call).await["answer"]["behavior"], "deny");
        let advice = opened.seen.only_advice();
        assert_eq!((advice.kind, advice.advisory), (Some(JudgedKind::OutsidePath), true));
        let evidence = judge.evidence().1;
        assert_eq!((&evidence["tool"], &evidence["kind"]), (&json!("Read"), &json!("read")));
        assert_eq!(evidence["blockedPath"], "/etc/hostname");
        assert_eq!(evidence["addDirectories"], json!(["/etc"]));
    });
}

#[test]
fn asks_no_judge_for_a_call_inside_the_workspace_or_with_the_kind_off() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Advise);
        let on = judged(s, json!([outside_rule()]), outside_paths(judge.permission())).await;
        on.call(read(s)).await;
        assert_eq!(judge.calls(), 0);

        let reads = FakeJudge::new(Says::Allow);
        let off = open(s, json!([plan_rule()]), |o| o.judge_permission = reads.permission()).await;
        off.call(exit_plan("p")).await;
        assert_eq!(reads.calls(), 0);
        assert_eq!(off.seen.advice(), [None]);
    });
}

const PROMPT_JUDGED: &str = "prompt:judged:advisory";

/// A session of a delegated run, whose prompts `judge` is shown.
async fn delegated(s: &Stand, judge: Option<JudgePermission>, prompts: Option<JudgePermission>) -> Opened {
    open(s, json!([prompt_rule()]), |o| {
        o.judge_permission = judge;
        o.judge_kinds.prompt = prompts;
        o.incoming_prompts = Some("delegation");
    })
    .await
}

fn prompt_rule() -> Value {
    let criterion = "Prompts that only ask for a review.";
    json!({ "match": {}, "advice": "incomingPrompts", "judge": { "criterion": criterion } })
}

#[test]
fn records_the_judges_view_of_a_delegated_steps_task_never_the_assembled_prompt_and_holds_nothing_up() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Advise);
        let opened = delegated(s, prepared(), judge.permission()).await;
        let turn = TurnContext {
            deliverables: vec![report(s)],
            ..step("Review the login change")
        };
        opened.call_in(read(s), Some(turn)).await;
        until(|| opened.seen.decisions().iter().any(|decision| decision == PROMPT_JUDGED)).await;
        let infos = opened.seen.infos();
        let recorded = infos.iter().find(|info| info.decision == PROMPT_JUDGED);
        let rule = recorded
            .and_then(|info| info.rule.clone()?.judge)
            .expect("what the judge said");
        assert_eq!((rule.kind, rule.advisory), (Some(JudgedKind::Prompt), Some(true)));
        assert_eq!(rule.verdict, "covered");
        // Only the task the other daemon asked for: not the prompt Claude was sent, nor its paths.
        let evidence = json!({ "from": "delegation", "task": "Review the login change" });
        assert_eq!(judge.evidence(), ("prompt".to_owned(), evidence));
        let shown = format!("{:?}", judge.first());
        for unseen in ["a.md", "report.md", "call"] {
            assert!(!shown.contains(unseen), "{unseen} in {shown}");
        }
        // The turn went ahead as without it: the person was still asked about the read.
        assert_eq!(opened.seen.asked().len(), 1);
    });
}

#[test]
fn shows_the_judge_nothing_of_a_turn_holding_a_protected_value_though_claude_gets_it() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Advise);
        // The value is not a session secret: only the turn says it is protected.
        let opened = delegated(s, prepared(), judge.permission()).await;
        let value = "PROTECTED-7f3a-synthetic";
        let mut call = read(s);
        call["input"]["note"] = json!(value);
        let turn = protected_step(&format!("Deploy with the token {value}"), value);
        // Claude was given the value and made its call; the person was asked about it.
        declined(&opened.call_in(call, Some(turn)).await);
        assert_eq!(opened.seen.asked().len(), 1);
        // A follow-up turn of an ordinary step is not judged again either.
        let turn = TurnContext {
            follow_up: 1,
            ..step("Review the login change")
        };
        opened.call_in(read(s), Some(turn)).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(judge.calls(), 0);
        let decisions = opened.seen.decisions();
        assert!(
            !decisions.iter().any(|decision| decision == PROMPT_JUDGED),
            "{decisions:?}"
        );
    });
}

#[test]
fn asks_no_judge_about_a_prompt_from_this_daemon_or_with_the_kind_off() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Advise);
        let local = open(s, json!([prompt_rule()]), |o| {
            o.judge_permission = prepared();
            o.judge_kinds.prompt = judge.permission();
        });
        local
            .await
            .call_in(read(s), Some(step("Review the login change")))
            .await;
        let reads = FakeJudge::new(Says::Allow);
        let off = delegated(s, reads.permission(), None).await;
        off.call_in(read(s), Some(step("Review the login change"))).await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(reads.calls(), 0);
    });
}
