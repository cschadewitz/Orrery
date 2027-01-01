//! Orrery's step tools on the Claude Agent SDK route (#1142): `report_deliverable` and `update_plan` on the
//! in-process `orrery` server. From packages/agents/test/claude-sdk-orrery-step-tools-1142.test.ts.
//!
//! The updates the tools put on the step are collected as the session's listeners would get them.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{AbortSignal, LocalBoxFuture, Promise, Result, json, silent_logger};
use orrery_claude::adapter::SdkMcpServer;
use orrery_claude::orrery_tools::{CLAUDE_ORRERY_PLAN, OrreryStepToolsOptions, OrreryTools, claude_sdk_orrery_server};
use orrery_claude::permission_bridge::ClaudeSdkPermissionBridge;
use orrery_codex::codex_app_server_orrery_tools::step_refusals as refusals;
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::{TurnDeliverable, summarize_update};
use orrery_js::json::{from_value, to_value};
use orrery_testkit::{assert_includes, until};
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::Turn;
use crate::mcp::local_host;
use crate::orrery_read::told;
use crate::stand::stand;
use crate::support::{TempDir, run};

/// Whether a file is there, as the agent's host says.
type Exists = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<bool>>>;

/// A step whose Claude has the tools: its live turn, if there is one, and what reached the step.
struct Step {
    turn: Rc<RefCell<Option<&'static str>>>,
    updates: Rc<RefCell<Vec<SessionUpdate>>>,
    server: SdkMcpServer,
}

impl Step {
    fn new(deliverables: &[TurnDeliverable]) -> Self {
        let on_the_host: Exists = Rc::new(|path| Box::pin(async move { local_host().fs().exists(&path).await }));
        Self::with(deliverables, on_the_host)
    }

    fn with(deliverables: &[TurnDeliverable], exists: Exists) -> Self {
        let turn = Rc::new(RefCell::new(Some("turn-1")));
        let updates: Rc<RefCell<Vec<SessionUpdate>>> = Rc::default();
        let (now, into, deliverables) = (turn.clone(), updates.clone(), deliverables.to_vec());
        let step = OrreryStepToolsOptions {
            live_turn: Rc::new(move || now.borrow().map(str::to_owned)),
            deliverables: Rc::new(move || deliverables.clone()),
            exists,
            emit: Rc::new(move |update| into.borrow_mut().push(update)),
            logger: silent_logger(),
        };
        let server = claude_sdk_orrery_server(OrreryTools {
            step: Some(step),
            ..OrreryTools::default()
        });
        Step { turn, updates, server }
    }

    /// What the tool answered, and whether that is a refusal.
    async fn call(&self, name: &str, arguments: Value) -> (String, bool) {
        let call = json!({ "name": name, "arguments": arguments });
        told(&self.server.tools.call(call, AbortSignal::never()).await.unwrap())
    }

    async fn plan(&self, entries: Value) -> (String, bool) {
        self.call("update_plan", json!({ "entries": entries })).await
    }

    async fn report(&self, deliverable: &str) -> (String, bool) {
        let arguments = json!({ "deliverable": deliverable });
        self.call("report_deliverable", arguments).await
    }

    fn updates(&self) -> Vec<SessionUpdate> {
        self.updates.borrow().clone()
    }
}

/// The step's only deliverable, `report`, and its path, where nothing is written yet.
fn report_in(dir: &TempDir) -> (TurnDeliverable, String) {
    let path = dir.join("report.md");
    let report = TurnDeliverable {
        kind: "document".into(),
        name: Some("report".into()),
        path: path.clone(),
        required: true,
        media_type: None,
    };
    (report, path)
}

fn refusal(text: &str) -> (String, bool) {
    (text.to_owned(), true)
}

#[test]
fn it_lists_the_step_tools_and_the_read_only_when_it_is_given() {
    run(async {
        let listed = Step::new(&[]).server.tools.list(None, AbortSignal::never()).await;
        let listed = listed.unwrap();
        let names: Vec<&Value> = listed["tools"].as_array().unwrap().iter().map(|t| &t["name"]).collect();
        assert_eq!(names, ["report_deliverable", "update_plan"]);
    });
}

#[test]
fn it_puts_a_plan_on_the_step_as_todo_writes_would_be() {
    run(async {
        let step = Step::new(&[]);
        let entries = json!([
            { "content": "Read the spec", "status": "completed" },
            { "content": "Write the report", "status": "in_progress", "priority": "high" },
        ]);
        let said = step.plan(entries).await;
        assert_eq!(said, ("Plan updated: 2 entries, 1 completed.".to_owned(), false));
        let updates = step.updates();
        let expected = json!([{
            "sessionUpdate": "plan",
            "entries": [
                { "content": "Read the spec", "status": "completed", "priority": "medium" },
                { "content": "Write the report", "status": "in_progress", "priority": "high" },
            ],
        }]);
        assert_eq!(to_value(&updates), expected);
        assert_eq!(summarize_update(&updates[0]).kind, "plan");
    });
}

#[test]
fn it_refuses_a_plan_it_cannot_show_as_given_and_any_plan_outside_a_live_turn() {
    run(async {
        let step = Step::new(&[]);
        let entry = json!({ "content": "x", "status": "pending" });
        for entries in [
            json!([]),
            json!([{ "content": "x", "status": "done" }]),
            json!([{ "content": "x".repeat(501), "status": "pending" }]),
            json!([{ "content": " ", "status": "pending" }]),
            Value::from(vec![entry.clone(); 51]),
        ] {
            assert_eq!(step.plan(entries.clone()).await.0, refusals::BAD_PLAN, "{entries}");
        }
        step.turn.replace(None);
        assert_eq!(step.plan(json!([entry])).await.0, refusals::NO_TURN);
        assert_eq!(step.updates(), []);
    });
}

#[test]
fn it_reports_a_deliverable_that_is_written_by_name_or_by_path_as_a_notice_on_the_step() {
    run(async {
        let dir = TempDir::new();
        let (report, path) = report_in(&dir);
        let step = Step::new(&[report]);
        let not_yet = format!("Nothing is at {path} yet. Write the deliverable there first, then report it.");
        assert_eq!(step.report("report").await.0, not_yet);
        assert_eq!(step.updates(), []);

        dir.write("report.md", "# Report\n");
        let with_note = json!({ "deliverable": "report", "note": "The findings." });
        let (text, refused) = step.call("report_deliverable", with_note).await;
        assert!(!refused, "{text}");
        let checked_later = "Orrery checks every deliverable when your turn ends";
        assert!(text.contains(checked_later), "{text}");
        assert!(!step.report(&path).await.1);
        let updates = step.updates();
        let notice = json!({
            "sessionUpdate": "notice",
            "severity": "info",
            "title": "Deliverable reported: report",
            "description": "The findings.",
        });
        assert_includes(&updates[0], notice);
        let summary = json!({ "kind": "notice", "text": "Deliverable reported: report. The findings." });
        assert_eq!(to_value(&summarize_update(&updates[0])), summary);
    });
}

#[test]
fn it_refuses_a_report_of_anything_the_step_did_not_ask_for_and_outside_a_live_turn() {
    run(async {
        let dir = TempDir::new();
        let (report, _) = report_in(&dir);
        dir.write("report.md", "x");
        assert_eq!(Step::new(&[]).report("report").await.0, refusals::NO_DELIVERABLES);

        let step = Step::new(&[report]);
        let (other, _) = step.report(&dir.join("elsewhere.md")).await;
        assert!(other.contains("This step's deliverables: report."), "{other}");
        let long_note = json!({ "deliverable": "report", "note": "x".repeat(501) });
        let refused = step.call("report_deliverable", long_note).await;
        assert_eq!(refused.0, refusals::BAD_REPORT);
        step.turn.replace(None);
        assert_eq!(step.report("report").await.0, refusals::NO_TURN);
        assert_eq!(step.updates(), []);
    });
}

#[test]
fn it_says_nothing_on_a_later_step_when_the_reporting_turn_ended_while_the_file_was_checked() {
    run(async {
        let dir = TempDir::new();
        let (report, _) = report_in(&dir);
        dir.write("report.md", "x");
        let (checking, asked) = Promise::with_resolver();
        let (there, answer) = Promise::with_resolver();
        // The host's answer waits until the test gives it.
        let exists: Exists = Rc::new(move |_| {
            asked.resolve(());
            let there = there.clone();
            Box::pin(async move { Ok(there.await) })
        });
        let step = Step::with(&[report], exists);
        let next_turn = async {
            checking.await;
            // The turn ends, and the pooled session's next step is live by the time the host answers.
            step.turn.replace(Some("turn-2"));
            answer.resolve(true);
        };
        let (said, ()) = tokio::join!(step.report("report"), next_turn);
        assert_eq!(said, refusal(refusals::NO_TURN));
        assert_eq!(step.updates(), []);
    });
}

#[test]
fn it_lets_claude_call_them_without_a_policy_ask_in_a_live_turn() {
    run(async {
        let dir = TempDir::new();
        let mut o = Rc::new(Turn::default()).bridge_in(dir.path());
        o.permissions = from_value(json!({ "default": "deny", "rules": [] })).unwrap();
        o.orrery_tools = HashSet::from([CLAUDE_ORRERY_PLAN.to_owned()]);
        let bridge = ClaudeSdkPermissionBridge::new(o);
        let (input, context) = (json!({ "entries": [] }), json!({ "toolUseID": "toolu_1" }));
        let signal = AbortSignal::never();
        let asked = bridge.can_use_tool(CLAUDE_ORRERY_PLAN, &input, &context, &signal).await;
        assert_eq!(asked["behavior"], "allow");
    });
}

#[test]
fn a_session_with_a_host_serves_the_step_tools() {
    stand(async |s| {
        let log = s.dir.join("claude.log");
        let env = [("STAND_IN_LOG", &*log), ("STAND_IN_MCP_EARLY", "orrery")];
        s.open_with(&env, |o| o.host = Some(local_host())).await;
        until(|| !s.logged("claude.log", "mcp").is_empty()).await;
        let log = std::fs::read_to_string(&log).unwrap();
        for served in [r#""name":"report_deliverable""#, r#""name":"update_plan""#] {
            assert!(log.contains(served), "{log}");
        }
        assert!(!log.contains(r#""name":"read_file""#), "{log}");
    });
}
