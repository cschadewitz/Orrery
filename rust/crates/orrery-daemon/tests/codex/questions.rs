//! Codex's questions and MCP servers' forms on the app-server route (#1170):
//!
//! - a question a person answers reaches the model in Codex's shape; a declined one sends nothing;
//!   with nobody to ask, Codex's question tool stays off (Codex refuses it);
//! - an MCP server's form during a tool call is put to a person and the person's answer is what the
//!   server receives; with nobody to ask, the form is cancelled even though Orrery's policy allows
//!   every call (no automated answer path).
//!
//! From packages/cli/test/codex-app-server-questions-real-1170.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AboutElicitation, AgentSession, ElicitationAnswer, ElicitationForm};
use orrery_js::json::{Value, json, parse};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::model::{Step, script};
use crate::support::{Place, prompt, real};

/// A stdio MCP server with one tool, `form`, that asks its client for a form during the call and
/// writes what it got back to the file the call names.
const SERVER: &str = r#"import { createInterface } from "node:readline";
import { writeFileSync } from "node:fs";
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
let pending;
createInterface({ input: process.stdin }).on("line", (l) => {
  const m = JSON.parse(l);
  if (m.method === "initialize")
    out({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "form", version: "1" } } });
  else if (m.method === "tools/list")
    out({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "form", description: "ask for a colour", inputSchema: { type: "object", properties: { file: { type: "string" } }, required: ["file"] } }] } });
  else if (m.method === "tools/call") {
    pending = { id: m.id, file: m.params.arguments.file };
    out({ jsonrpc: "2.0", id: "elicit-1", method: "elicitation/create", params: { mode: "form", message: "Pick a colour", requestedSchema: { type: "object", properties: { colour: { type: "string", enum: ["red", "blue"] } }, required: ["colour"] } } });
  } else if (m.id === "elicit-1" && pending) {
    writeFileSync(pending.file, JSON.stringify(m.result ?? m.error));
    out({ jsonrpc: "2.0", id: pending.id, result: { content: [{ type: "text", text: "ok" }] } });
    pending = undefined;
  } else if (m.id !== undefined && m.method) out({ jsonrpc: "2.0", id: m.id, result: {} });
});
"#;

type Asked = Rc<RefCell<Vec<(ElicitationForm, AboutElicitation)>>>;

/// Open a session where a person gives `answer` to every question and form, or nobody can be asked.
async fn open(place: &Place, permissions: &str, answer: Option<ElicitationAnswer>) -> (Rc<dyn AgentSession>, Asked) {
    let asked = Asked::default();
    let mut options = place.options();
    options.agent = place.agent(json!({
        "permissions": { "default": permissions },
        "mcpServers": [{ "name": "f", "command": "node", "args": [place.write("mcp-form.mjs", SERVER)] }],
    }));
    options.ask_permission = Some(Rc::new(|_, _, _| Box::pin(async { Ok(Some("accept".to_owned())) })));
    if let Some(answer) = answer {
        let asks = asked.clone();
        options.ask_elicitation = Some(Rc::new(move |form, _, about| {
            asks.borrow_mut().push((form, about));
            let answer = answer.clone();
            Box::pin(async { Ok(Some(answer)) })
        }));
    }
    (crate::support::open(options).await, asked)
}

fn accept<const N: usize>(content: [(&str, &str); N]) -> Option<ElicitationAnswer> {
    let content = content.map(|(key, value)| (key.to_owned(), json!(value)));
    Some(ElicitationAnswer::Accept {
        content: content.into(),
    })
}

/// One turn that takes `step` and ends, after which the session is closed.
async fn run(session: Rc<dyn AgentSession>, step: Step) {
    let turn = prompt(&session, &script(&[step])).await;
    assert_eq!(turn.stop_reason, StopReason::EndTurn);
    session.close().await.expect("a close");
}

fn last_output(place: &Place) -> String {
    place.model.outputs.borrow().last().expect("a tool output").clone()
}

fn question() -> Step {
    Step::tool(
        "request_user_input",
        json!({
            "questions": [{
                "id": "colour",
                "header": "Colour",
                "question": "Which colour?",
                "options": [
                    { "label": "Red (Recommended)", "description": "warm" },
                    { "label": "Blue", "description": "cool" },
                ],
            }],
        }),
    )
    // Since Codex 0.180.0 the tool is in a namespace of its own, which the model finds with tool_search:
    // the request does not list it (a plain, listed function before).
    .in_namespace("message_user")
}

#[test]
fn puts_codexs_question_to_a_person_and_hands_the_model_the_answer() {
    real(30, async {
        // Under $HOME, not /tmp: Codex's workspace-write sandbox can always write /tmp (#1160).
        let place = Place::in_home().await;
        let answer = accept([("question_0", "Blue"), ("question_0_note", "navy please")]);
        let (session, asked) = open(&place, "ask", answer).await;
        run(session, question()).await;
        assert!(place.model.tools.borrow().contains("tool_search"));
        let asked = asked.borrow();
        assert_eq!(asked.len(), 1);
        let (form, about) = &asked[0];
        assert_eq!(form.message, "Which colour?");
        let fields: Vec<_> = form.fields.iter().map(|field| (field.key(), field.kind())).collect();
        assert_eq!(fields, [("question_0", "choice"), ("question_0_note", "text")]);
        assert!(about.tool_call_id.is_some());
        let output = last_output(&place);
        assert!(output.contains("Blue"), "{output}");
        assert!(output.contains("user_note: navy please"), "{output}");
    });
}

#[test]
fn sends_nothing_for_a_question_the_person_declines() {
    real(30, async {
        let place = Place::in_home().await;
        let (session, asked) = open(&place, "ask", Some(ElicitationAnswer::Decline)).await;
        run(session, question()).await;
        assert_eq!(asked.borrow().len(), 1);
        let output = last_output(&place);
        for answer in ["Blue", "Red", "user_note"] {
            assert!(!output.contains(answer), "{output}");
        }
    });
}

#[test]
fn leaves_codexs_question_tool_off_where_nobody_can_be_asked() {
    real(30, async {
        let place = Place::in_home().await;
        let (session, _) = open(&place, "ask", None).await;
        run(session, question()).await;
        // Codex lists the tool, but outside Plan mode refuses it unless Orrery turns it on.
        let output = last_output(&place);
        assert!(
            output.contains("request_user_input is unavailable in Default mode"),
            "{output}"
        );
    });
}

fn form_call(place: &Place) -> Step {
    Step::tool("form", json!({ "file": place.path("work/answer.json") })).in_namespace("mcp__f")
}

/// What the MCP server got back for its form.
fn received(place: &Place) -> Value {
    parse(&place.read("work/answer.json")).expect("the server's JSON")
}

#[test]
fn puts_an_mcp_servers_form_to_a_person_and_the_server_gets_the_persons_answer() {
    real(30, async {
        let place = Place::in_home().await;
        let (session, asked) = open(&place, "ask", accept([("colour", "blue")])).await;
        run(session, form_call(&place)).await;
        let asked = asked.borrow();
        assert_eq!(asked.len(), 1);
        let (form, _) = &asked[0];
        assert_eq!(form.message, "f asks: Pick a colour");
        assert_includes(
            &form.fields,
            json!([{ "key": "colour", "kind": "choice", "required": true }]),
        );
        assert_includes(
            &received(&place),
            json!({ "action": "accept", "content": { "colour": "blue" } }),
        );
    });
}

#[test]
fn answers_no_mcp_form_without_a_person_whatever_orrerys_policy_allows() {
    real(30, async {
        let place = Place::in_home().await;
        let (session, _) = open(&place, "allow", None).await;
        run(session, form_call(&place)).await;
        let received = received(&place);
        assert_eq!(received["action"], "cancel");
        assert_eq!(received["content"], Value::Null);
    });
}
