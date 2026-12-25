//! Codex's own code review through Orrery (#1176). A workspace with an uncommitted change is
//! reviewed in a session opened read-only:
//!
//! - the review runs through `review/start`, and its findings come back as the turn's answer;
//! - the agent's MCP servers are not started for a review session, while an ordinary session of the
//!   same agent starts them; a read-only session that names one is refused;
//! - what the reviewing model tries to write is not written: inside the sandbox the read-only thread
//!   refuses it, and Codex 0.171.0 runs its review with no approvals, so an escalation is rejected
//!   before any ask (one that did reach Orrery would be declined, whatever the policy).
//!
//! From packages/cli/test/codex-app-server-review-real-1176.test.ts.

use std::process::Command;
use std::rc::Rc;

use orrery_base::ErrorCode;
use orrery_codex::codex_app_server_config::CodexSandboxMode;
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentSession, AgentSpec, CodeReviewTarget, OpenSessionOptions, PromptOptions, TurnResult,
};
use orrery_daemon::codex_app_server_factory::codex_app_server_session_options;
use orrery_js::json::{json, stringify};
use pretty_assertions::assert_eq;

use crate::callbacks::{Seen, answering};
use crate::support::model::{Step, shell};
use crate::support::{Place, local_host, open, prompt_with, real, text, within};

/// An inert stdio MCP server: it offers no tool and does nothing but record, in the file its
/// argument names, that it was started.
const INERT_SERVER: &str = r#"import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";
appendFileSync(process.argv[2], "started\n");
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
createInterface({ input: process.stdin }).on("line", (l) => {
  const m = JSON.parse(l);
  if (m.method === "initialize")
    out({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "inert", version: "1" } } });
  else if (m.method === "tools/list") out({ jsonrpc: "2.0", id: m.id, result: { tools: [] } });
  else if (m.id !== undefined) out({ jsonrpc: "2.0", id: m.id, result: {} });
});
"#;

/// A repository with one commit and an uncommitted change to review.
async fn changed() -> Place {
    let place = Place::new().await;
    let git = |args: &[&str]| {
        let done = Command::new("git")
            .args(["-c", "user.name=orrery", "-c", "user.email=orrery@example.invalid"])
            .args(args)
            .current_dir(place.workspace())
            .status()
            .expect("git");
        assert!(done.success(), "git {args:?}: {done}");
    };
    git(&["init", "-q"]);
    place.write(
        "work/a.ts",
        "export const last = (xs: number[]) => xs[xs.length - 1];\n",
    );
    git(&["add", "a.ts"]);
    git(&["commit", "-qm", "first"]);
    place.write("work/a.ts", "export const last = (xs: number[]) => xs[xs.length];\n");
    place
}

/// The agent with the inert server, which writes `started.txt` when it starts.
fn with_inert_server(place: &Place) -> AgentSpec {
    let server = text(&place.write("inert-mcp.mjs", INERT_SERVER));
    let args = [server, place.path("started.txt")];
    place.agent(json!({ "mcpServers": [{ "name": "inert", "command": "node", "args": args }] }))
}

fn uncommitted() -> PromptOptions {
    PromptOptions {
        review: Some(CodeReviewTarget::UncommittedChanges),
        ..PromptOptions::default()
    }
}

async fn review(session: &Rc<dyn AgentSession>) -> TurnResult {
    let options = PromptOptions {
        timeout_ms: Some(90_000),
        ..uncommitted()
    };
    prompt_with(session, "", options).await
}

#[test]
fn reviews_the_uncommitted_change_read_only_the_findings_come_back_and_nothing_is_written() {
    real(30, async {
        let place = changed().await;
        let findings = json!({
            "findings": [{
                "title": "[P1] last() reads past the end",
                "body": "xs[xs.length] is always undefined.",
                "confidence_score": 0.9,
                "priority": 1,
                "code_location": {
                    "absolute_file_path": place.path("work/a.ts"),
                    "line_range": { "start": 1, "end": 1 },
                },
            }],
            "overall_correctness": "patch is incorrect",
            "overall_explanation": "The change breaks last().",
            "overall_confidence_score": 0.9,
        });
        // The reviewing model tries to write: once inside the sandbox, once asking to go beyond it.
        let escalated = json!({
            "cmd": "touch escalated.txt",
            "sandbox_permissions": "require_escalated",
            "justification": "to fix it",
        });
        let writes = vec![shell("touch inside.txt"), Step::tool("exec_command", escalated)];
        *place.model.unscripted.borrow_mut() = Some(writes);
        *place.model.final_text.borrow_mut() = Some(stringify(&findings));
        let mut options = place.options_for(CodexSandboxMode::ReadOnly);
        // A policy that would allow anything: a review allows nothing beyond its sandbox anyway.
        options.agent = place.agent(json!({ "permissions": { "default": "allow" } }));
        let (ask, asked) = answering(|_| "accept");
        options.ask_permission = Some(ask);
        let decisions = Seen::new();
        let seen = decisions.clone();
        options.on_permission = Some(Rc::new(move |decision| seen.push(decision)));
        let session = open(options).await;
        assert!(session.code_review());
        let turn = review(&session).await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        let answer = turn.final_answer.expect("the review's findings");
        assert!(answer.contains("last() reads past the end"), "{answer}");
        session.close().await.expect("a close");
        assert!(!place.exists("work/inside.txt"));
        assert!(!place.exists("work/escalated.txt"));
        // Codex runs its review with no approvals at all: the ask to go beyond the sandbox never
        // reached Orrery (which would have declined it), and nobody was asked.
        assert_eq!(asked.all(), []);
        assert_eq!(decisions.all(), []);
        let outputs = place.model.outputs.borrow().join("\n");
        assert!(outputs.contains("Read-only file system"));
        assert!(outputs.contains("cannot ask for escalated permissions"));
        // Codex wrote the review's prompt itself, and told the model its file system is read-only.
        let requests = place.model.requests.borrow();
        let first = &requests[0];
        assert!(first.contains("Review the current code changes (staged, unstaged, and untracked files)"));
        assert!(first.contains(r#"<entry access=\"read\"><special>:root</special></entry>"#));
    });
}

#[test]
fn starts_the_agents_mcp_server_for_an_ordinary_session_and_never_for_a_review_session() {
    real(30, async {
        let place = changed().await;
        let agent = with_inert_server(&place);
        // As the session factory opens one.
        let open_from_factory = |read_only: bool| {
            let mut options = OpenSessionOptions::new(local_host(), agent.clone(), place.path("work"));
            options.read_only = read_only;
            open(codex_app_server_session_options(&options, "0.0.0-test").expect("the driver's options"))
        };
        // A review session: the server is left out, and never starts.
        *place.model.final_text.borrow_mut() = Some("No findings.".to_owned());
        let reviewing = open_from_factory(true).await;
        let turn = review(&reviewing).await;
        assert_eq!(turn.final_answer.as_deref(), Some("No findings."));
        reviewing.close().await.expect("a close");
        assert!(!place.exists("started.txt"));
        // An ordinary session of the same agent starts it.
        let ordinary = open_from_factory(false).await;
        within(30, || {
            place.exists("started.txt") && place.read("started.txt").contains("started")
        })
        .await;
        ordinary.close().await.expect("a close");
    });
}

#[test]
fn refuses_a_read_only_session_that_names_an_mcp_server_before_anything_starts() {
    real(30, async {
        let place = changed().await;
        let mut options = place.options_for(CodexSandboxMode::ReadOnly);
        options.agent = with_inert_server(&place);
        let error = open_codex_app_server_session(options).await.err().expect("a refusal");
        assert_eq!(error.code(), &ErrorCode::NotSupported);
        assert_eq!(error.detail("reason"), Some(&json!("codex-read-only-mcp")));
        assert!(!place.exists("started.txt"));
    });
}

#[test]
fn refuses_a_review_in_a_session_that_can_write_before_codex_is_asked() {
    real(30, async {
        let place = changed().await;
        let session = place.open().await;
        let before = place.model.requests.borrow().len();
        let refused = session.prompt("".into(), uncommitted()).await;
        assert_eq!(refused.expect_err("a refusal").code(), &ErrorCode::NotSupported);
        session.close().await.expect("a close");
        assert_eq!(place.model.requests.borrow().len(), before);
    });
}
