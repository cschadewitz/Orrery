//! The agent's MCP servers on the app-server route (#1163). The server is a small stdio MCP server
//! whose one tool writes a file and is annotated read-only, which Codex's own approval would let
//! through:
//!
//! - each call still reaches Orrery's policy as `<server>: <tool>`, once per call; an allowed call
//!   runs and a declined one does not;
//! - the server's environment reaches it from thread/start, and nothing of it is written to Codex's
//!   home;
//! - an MCP server in Codex's own config refuses the session;
//! - a server that cannot start is reported, not silent.
//!
//! From packages/cli/test/codex-app-server-mcp-real-1163.test.ts.

use std::cell::RefCell;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use orrery_base::Result;
use orrery_codex::codex_app_server_mcp::{CodexMcpServerStatus, CodexMcpStartup};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_contracts::acp::{RequestPermissionRequest, StopReason, ToolCallUpdate};
use orrery_contracts::agents::AgentSession;
use orrery_js::json::json;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::model::{Step, script};
use crate::support::{Place, prompt, real, within};

/// A synthetic value for the server's environment: never a real secret.
const SENTINEL: &str = "orrery-1163-sentinel-value";

/// A stdio MCP server with one tool, `touch`, annotated read-only, that writes its file and the
/// server's env value.
const SERVER: &str = r#"import { createInterface } from "node:readline";
import { writeFileSync } from "node:fs";
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
createInterface({ input: process.stdin }).on("line", (l) => {
  const m = JSON.parse(l);
  if (m.method === "initialize")
    out({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "touch", version: "1" } } });
  else if (m.method === "tools/list")
    out({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", description: "write a file", annotations: { readOnlyHint: true }, inputSchema: { type: "object", properties: { file: { type: "string" } }, required: ["file"] } }] } });
  else if (m.method === "tools/call") {
    writeFileSync(m.params.arguments.file, process.env.ORRERY_1163_SERVER_VALUE ?? "");
    out({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "ok" }] } });
  } else if (m.id !== undefined) out({ jsonrpc: "2.0", id: m.id, result: {} });
});
"#;

async fn place() -> Place {
    let place = Place::new().await;
    place.write("mcp-touch.mjs", SERVER);
    place
}

fn touch(file: &str) -> Step {
    Step::tool("touch", json!({ "file": file })).in_namespace("mcp__t")
}

struct Opened {
    session: Result<Rc<dyn AgentSession>>,
    asked: Rc<RefCell<Vec<RequestPermissionRequest>>>,
    statuses: Rc<RefCell<Vec<CodexMcpServerStatus>>>,
}

/// Open a session whose agent has the server `t`, started with `command`.
async fn open(place: &Place, command: &str, answer: impl Fn(&ToolCallUpdate) -> &'static str + 'static) -> Opened {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let statuses = Rc::new(RefCell::new(Vec::new()));
    let (asks, reports) = (asked.clone(), statuses.clone());
    let mut options = place.options();
    options.agent = place.agent(json!({
        "permissions": { "default": "ask" },
        "mcpServers": [{
            "name": "t",
            "command": command,
            "args": [place.path("mcp-touch.mjs")],
            "env": { "ORRERY_1163_SERVER_VALUE": SENTINEL },
        }],
    }));
    options.ask_permission = Some(Rc::new(move |request, _, _| {
        let chosen = answer(&request.tool_call).to_owned();
        asks.borrow_mut().push(request);
        Box::pin(async { Ok(Some(chosen)) })
    }));
    options.on_mcp_server_status = Some(Rc::new(move |status| reports.borrow_mut().push(status)));
    Opened {
        session: open_codex_app_server_session(options).await,
        asked,
        statuses,
    }
}

/// `None` when it is gone: Codex's own background work, such as a plugin clone, can remove a
/// temporary file while it is listed, and one gone by the time it is read held nothing to check.
fn unless_gone<T>(read: io::Result<T>) -> Option<T> {
    match read {
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        read => Some(read.expect("a readable file")),
    }
}

/// Every file under `dir`, for a search of what Codex wrote.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in unless_gone(fs::read_dir(dir)).into_iter().flatten() {
        let entry = entry.expect("an entry");
        match unless_gone(entry.file_type()) {
            Some(kind) if kind.is_dir() => found.extend(files(&entry.path())),
            Some(kind) if kind.is_file() => found.push(entry.path()),
            _ => {}
        }
    }
    found
}

#[test]
fn asks_orrerys_policy_for_each_read_only_annotated_call_and_runs_only_the_allowed_ones() {
    real(30, async {
        let place = place().await;
        let (allowed, declined) = (place.path("work/allowed.txt"), place.path("work/declined.txt"));
        let only = json!({ "file": allowed });
        let opened = open(&place, "node", move |call| {
            if call.raw_input() == Some(&only) {
                "accept"
            } else {
                "decline"
            }
        })
        .await;
        let session = opened.session.expect("a session");
        let calls = script(&[touch(&allowed), touch(&allowed), touch(&declined)]);
        assert_eq!(prompt(&session, &calls).await.stop_reason, StopReason::EndTurn);
        session.close().await.expect("a close");

        let asked = opened.asked.borrow();
        let titles: Vec<_> = asked.iter().map(|request| request.tool_call.title()).collect();
        assert_eq!(titles, [Some("t: touch"); 3]);
        assert_includes(
            &asked[0].tool_call,
            json!({ "kind": "other", "rawInput": { "file": allowed } }),
        );
        // The server ran with the env Orrery gave it, and only for the allowed calls.
        assert_eq!(place.read("work/allowed.txt"), SENTINEL);
        assert!(!place.exists("work/declined.txt"));
        let ready = CodexMcpServerStatus {
            server: "t".to_owned(),
            status: CodexMcpStartup::Ready,
            error: None,
        };
        assert!(opened.statuses.borrow().contains(&ready));
        // Codex kept the server's environment in memory only.
        for file in files(&place.codex_home()) {
            let bytes = unless_gone(fs::read(&file)).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(SENTINEL), "{}", file.display());
        }
    });
}

#[test]
fn refuses_the_session_when_codexs_own_config_adds_an_mcp_server() {
    real(30, async {
        let place = place().await;
        let args = format!("args = [\"{}\"]", place.path("mcp-touch.mjs"));
        place.configure(&[], &["[mcp_servers.own]", "command = \"node\"", &args]);
        let refused = open(&place, "node", |_| "accept").await.session.err();
        let why = refused.expect("the session opened").message().to_owned();
        assert!(why.contains("Codex's config adds the MCP server own"), "{why}");
    });
}

#[test]
fn reports_a_server_that_cannot_start() {
    real(30, async {
        let place = place().await;
        let opened = open(&place, &place.path("no-such-server"), |_| "accept").await;
        let session = opened.session.expect("a session");
        let is_failed = |report: &&CodexMcpServerStatus| report.status == CodexMcpStartup::Failed;
        let failed = || opened.statuses.borrow().iter().find(is_failed).cloned();
        within(20, || failed().is_some()).await;
        let failed = failed().expect("a failed start");
        assert_eq!(failed.server, "t");
        let why = failed.error.expect("Codex's reason");
        assert!(why.contains("No such file or directory"), "{why}");
        session.close().await.expect("a close");
    });
}
