//! Orrery's permission answers (#1122): what runs, what a person is asked, and what the model is told.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result, json};
use orrery_contracts::acp::{PermissionOptionKind, StopReason};
use orrery_contracts::agents::local_mcp::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_js::json::{Value, to_value};
use orrery_js::regexp;
use orrery_model::HookTelemetryDecision;
use pretty_assertions::assert_eq;

use crate::model::{bash, call};
use crate::people::Person;
use crate::place::{Updates, close, never_says, prompt, real, real_with, says};

/// #1123.
#[test]
fn runs_a_read_in_the_workspace_and_denies_bash_grep_and_a_read_outside_it_and_the_hook_records_each() {
    real(async |p| {
        let session = p
            .open(p.options(json!({ "diagnostics": { "toolCalls": "keep" } })))
            .await;
        let lines = Rc::new(RefCell::new(Vec::new()));
        let kept = lines.clone();
        session
            .hook_telemetry()
            .expect("telemetry")
            .attach(Rc::new(move |more| {
                kept.borrow_mut().extend(more);
                Box::pin(async { Ok(()) })
            }));
        let updates = Updates::of(&session);
        prompt(
            &session,
            &call("Read", json!({ "file_path": p.at("workspace/notes.txt") })),
        )
        .await;
        says(&updates.text(), "orrery-1120-inside");
        prompt(&session, &bash(&format!("echo x > {}", p.at("workspace/marker.txt")))).await;
        assert!(!p.exists("workspace/marker.txt"));
        let grep = json!({ "pattern": "orrery", "path": p.at("workspace") });
        prompt(&session, &call("Grep", grep)).await;
        prompt(
            &session,
            &call("Read", json!({ "file_path": p.at("outside/secret.txt") })),
        )
        .await;
        let ended = ["completed", "failed", "failed", "failed"].map(|status| Some(status.to_owned()));
        assert_eq!(updates.tool_calls(), ended);
        never_says(&updates.text(), "orrery-1120-outside");
        close(session).await;
        // Orrery's in-process hook saw every call real Claude made, and recorded what it decided. (This
        // Claude Code has no Grep tool: it refuses that call before any hook, and runs nothing.)
        let lines = lines.borrow();
        let decided: Vec<_> = lines
            .iter()
            .map(|line| (line.tool.as_str(), line.decision, line.rule.as_deref()))
            .collect();
        assert_eq!(
            decided,
            [
                ("Read", HookTelemetryDecision::Allow, Some("policy")),
                ("Bash", HookTelemetryDecision::Ask, Some("policy")),
                ("Read", HookTelemetryDecision::Ask, Some("policy")),
            ]
        );
        for line in lines.iter() {
            assert!(line.tool_use_id.as_ref().unwrap().starts_with("toolu_"));
        }
    });
}

struct Coordinator {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
    calls: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl LocalMcpServer for Coordinator {
    fn name(&self) -> &str {
        &self.info.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    async fn call(
        &self,
        tool: &str,
        _args: Value,
        _signal: AbortSignal,
        _context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        self.calls.borrow_mut().push(tool.to_owned());
        Ok(LocalMcpToolResult::text("orrery-2428-run"))
    }
}

/// The coordinator's host session (#1904, #2428). A Claude Code that loads a built-in plugin or tool Orrery
/// does not switch off is stopped on its first turn (#2401), so this fails when a new pin has one.
#[test]
fn opens_the_coordinators_tool_only_session_with_only_orrerys_tools_and_no_plugin_and_bash_refused() {
    real_with(&["coordinator"], async |p| {
        let schema = json!({ "type": "object", "properties": {} });
        let server = Rc::new(Coordinator {
            info: LocalMcpServerInfo {
                name: "orrery-coordinator".to_owned(),
                version: "0.1.0".to_owned(),
            },
            tools: vec![LocalMcpTool {
                name: "list_runs".to_owned(),
                description: "Lists runs.".to_owned(),
                input_schema: schema.as_object().unwrap().clone(),
            }],
            calls: RefCell::default(),
        });
        let mut options = p.options(json!({ "permissions": { "default": "deny", "rules": [] } }));
        options.own_tools_none = true;
        options.local_mcp_servers = Some(vec![server.clone()]);
        let session = p.open(options).await;
        assert!(session.own_tools_none());
        let updates = Updates::of(&session);
        let tool = "mcp__orrery-coordinator__list_runs";
        assert_eq!(
            prompt(&session, &call(tool, json!({}))).await.stop_reason,
            StopReason::EndTurn
        );
        assert_eq!(*server.calls.borrow(), ["list_runs"]);
        says(&updates.text(), "orrery-2428-run");
        // Claude Code also sends the model an inert entry of its own ("never call this tool"), which it does
        // not list among the session's tools and has nothing behind.
        for request in p.model.requests.borrow().iter() {
            let tools = request["tools"].as_array().unwrap().iter();
            let mut names: Vec<_> = tools.map(|tool| tool["name"].as_str().unwrap()).collect();
            names.retain(|name| *name != "DeferredToolPlaceholder");
            assert_eq!(names, [tool]);
        }
        prompt(
            &session,
            &bash(&format!("echo x > {}", p.at("workspace/tool-only.txt"))),
        )
        .await;
        assert!(!p.exists("workspace/tool-only.txt"));
        assert_eq!(*server.calls.borrow(), ["list_runs"]);
        close(session).await;
    });
}

#[test]
fn asks_the_person_and_allows_once_only_and_tells_the_model_when_they_decline() {
    real(async |p| {
        let person = Person::who(|request, _| {
            let command = crate::people::title(request);
            if command.starts_with("echo x") {
                PermissionOptionKind::AllowOnce
            } else {
                PermissionOptionKind::RejectOnce
            }
        });
        let reads = json!({ "match": { "kind": "read", "titlePattern": "^Read notes\\.txt$" }, "decision": "ask" });
        let mut options = p.options(json!({ "permissions": { "rules": [reads] } }));
        options.ask_permission = person.ask();
        let session = p.open(options).await;
        let updates = Updates::of(&session);

        let allowed = bash(&format!("echo x >> {}", p.at("workspace/allowed.txt")));
        prompt(&session, &allowed).await;
        assert_eq!(p.read("workspace/allowed.txt"), "x\n");
        // Allowed once: Claude remembers nothing, and the same command is asked again.
        prompt(&session, &allowed).await;
        assert_eq!(p.read("workspace/allowed.txt"), "x\nx\n");
        let asked = person.titles();
        assert_eq!(
            asked.iter().filter(|title| title.starts_with("echo x")).count(),
            2,
            "{asked:?}"
        );

        let before = p.model.count();
        prompt(&session, &bash(&format!("echo y > {}", p.at("workspace/declined.txt")))).await;
        assert!(!p.exists("workspace/declined.txt"));
        // The model is told the person declined it.
        says(&p.model.told(before), "The person declined this tool call.");

        // A read Claude would run by itself still reaches the person when a rule asks about it.
        prompt(
            &session,
            &call("Read", json!({ "file_path": p.at("workspace/notes.txt") })),
        )
        .await;
        assert_eq!(person.titles().last().unwrap(), "Read notes.txt");
        never_says(&updates.text(), "orrery-1120-inside");
        close(session).await;
    });
}

/// #1135.
#[test]
fn shows_the_person_claudes_plan_with_its_ask_to_start_and_sends_a_keep_planning_note_back() {
    real(async |p| {
        const PLAN: &str = "## orrery-1135 plan\n1. Add the migration";
        let tool = |request: &Value| request["toolCall"]["_meta"]["claudeAgentSdk"]["toolName"].clone();
        let person = Person::who(move |request, invocation| {
            if tool(&to_value(request)) != "ExitPlanMode" {
                return PermissionOptionKind::AllowOnce;
            }
            let note = invocation.and_then(|invocation| invocation.on_answer_note.clone());
            note.expect("a place for a note")("orrery-1135-note: split the backfill");
            PermissionOptionKind::RejectOnce
        });
        let mut options = p.options(json!({}));
        options.ask_permission = person.ask();
        let session = p.open(options).await;
        // In plan mode Claude Code names the one file the plan goes in; the model writes it there, and
        // Claude Code hands the file's text to the ask as the plan.
        prompt(&session, &call("EnterPlanMode", json!({}))).await;
        prompt(&session, "what now").await;
        let last = p.model.since(p.model.count() - 1);
        let named = regexp!(r"create your plan at (\S+\.md)")
            .exec(&last)
            .expect("the plan's file");
        let file = named.get(1).expect("its path").to_owned();
        prompt(&session, &call("Write", json!({ "file_path": file, "content": PLAN }))).await;
        let before = p.model.count();
        prompt(&session, &call("ExitPlanMode", json!({ "plan": PLAN }))).await;
        let asked: Vec<_> = person.asked.borrow().iter().map(to_value).collect();
        let exit = asked.iter().find(|request| tool(request) == "ExitPlanMode");
        let exit = exit.unwrap_or_else(|| panic!("{asked:?}"));
        assert_eq!(
            exit["toolCall"]["content"],
            json!([{ "type": "content", "content": { "type": "text", "text": PLAN } }])
        );
        says(
            &p.model.told(before),
            "The person declined this tool call. Their note: orrery-1135-note: split the backfill",
        );
        close(session).await;
    });
}
