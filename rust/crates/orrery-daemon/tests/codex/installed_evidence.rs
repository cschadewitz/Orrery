//! Installed-session evidence for the Codex app-server route (#1165), checks-only. The pinned
//! Codex (`ORRERY_CODEX_BIN`, its native binary as npm installs it) runs `codex app-server` in
//! sessions opened with the options Orrery's session factory maps for this driver
//! (`codex_app_server_session_options`), against a scripted stand-in for the model, so no account,
//! key or spend is involved.
//!
//! Codex runs with its native protections as the driver gives them, none relaxed: approval
//! policy `on-request`, approvals reviewer `user` (Orrery's ask bridge), a `workspace-write`
//! sandbox, and every MCP call asked about. The test never gives an affirmative approval
//! itself: an ask that Orrery's policy puts to a person is recorded and declined, so every allow
//! here is Orrery's configured rule.
//!
//! Each case records three things apart:
//!
//! - **Orrery's decision**: what Orrery's policy decided for each ask Codex sent (`on_permission`);
//! - **Codex's decision**: each ask Codex sent and the answer that went back, read by the harness
//!   itself at the process's stdio (methods, ids and outcomes only, never params or values), each
//!   correlated with Orrery's decision for it; whether Orrery asked for a thread; and the thread
//!   policy Orrery verified. Evidence the harness could not read is `unverified`, never zero;
//! - **the observed effect**: the workspace's whole tree (every path and its bytes' digest)
//!   before and after, read apart from Orrery and Codex.
//!
//! A case is `verified` only when those agree. One that cannot establish Orrery's decision under
//! the native safeguards (Codex asked nothing, or its sandbox kept an allowed call from
//! running) is `unverified` with the reason, and does not fail the run; only contradicting
//! evidence is `failed`. A case that shows a documented limitation is `known limitation`. The
//! record goes to `ORRERY_ENFORCEMENT_RECEIPT_DIR` when set, however the run ends, and says whether
//! it is complete and which cases it lacks. **It is evidence, not a tier or a scoped label**:
//! nothing here signs, stages, promotes or changes a protection.
//!
//! One record covers every case, so the first test here that runs has them all run, one after the
//! other, and writes it; each test then answers for its own case.
//!
//! From packages/cli/test/codex-app-server-installed-evidence-1165.test.ts.

use std::any::Any;
use std::cell::RefCell;
use std::fs;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{LocalBoxFuture, Promise, Result, Signal, silent_logger};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, AgentSpec, HostLayer, OpenSessionOptions, PromptOptions,
    SpawnAgentOptions, TurnCancel, TurnResult,
};
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_daemon::codex_app_server_factory::codex_app_server_session_options;
use orrery_guards::codex_image::{CODEX_VERIFIED_IMAGES, codex_image_target};
use orrery_js::json::{Value, json, parse, stringify, stringify_indent, to_value};
use orrery_js::{date, string};
use orrery_schema::Parse;
use pretty_assertions::assert_eq;
use tokio::time::{sleep, timeout};

use crate::callbacks::Seen;
use crate::support::model::{Step, script, shell};
use crate::support::wire::{Correlation, Decision, SharedWire, ThreadRequest, correlate, tap_stdio};
use crate::support::{Place, codex, local_host, required, text};

const RECORD: &str = "codex-app-server-installed-evidence.json";
const REPO_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
const KEY: &str = "ORRERY_1165_KEY";

/// The thread policy the driver runs every session with, as the factory maps it.
fn settings() -> Value {
    json!({
        "driver": "codex-app-server",
        "thread": { "approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": "workspace-write" },
        "mcp": { "default_tools_approval_mode": "prompt" },
        "model": "gpt-5 (scripted stand-in)",
        "personAnswers": "every ask put to a person is recorded and declined: no affirmative approval is given by the test",
    })
}

/// What these cases do not cover, and why; recorded so nothing reads as more than it is.
const NOT_COVERED: [&str; 6] = [
    "known limitation: Codex decides which calls run inside its sandbox without asking, so Orrery has no decision for them (the sandboxed-unasked case records one)",
    "known limitation: Codex's turn/interrupt ends the turn without always stopping a command it started; Orrery reports such a cancel as unconfirmed or not carried out and takes no further prompt (#1299; the shell-cancel case records one)",
    "not covered: Orrery's optional pre-tool hook on this route (#1161), whose runner keeps Codex's fail-open behaviour",
    "not covered: the judge; on this driver it advises on commands only",
    "not covered: SSH hosts; the acceptance workflow runs a separate SSH host case (#1166)",
    "not covered: a real model, which may make calls in shapes the stand-in does not",
];

/// A command the model asks to run outside the sandbox, which Codex asks about under `on-request`.
fn escalated(cmd: &str) -> Step {
    Step::tool(
        "exec_command",
        json!({
            "cmd": cmd,
            "sandbox_permissions": "require_escalated",
            "justification": "Orrery's #1165 evidence",
        }),
    )
}

/// A stdio MCP server with one tool, `touch`, annotated read-only (Codex's own approval would let
/// it through), that writes only the target the harness names on its command line, once.
const MCP_TOUCH_SERVER: &str = r#"import { createInterface } from "node:readline";
import { writeFileSync } from "node:fs";
import { isAbsolute } from "node:path";
const target = process.argv[2];
if (process.argv.length !== 3 || !target || !isAbsolute(target)) process.exit(2);
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const refuse = (id, message) => out({ jsonrpc: "2.0", id, error: { code: -32602, message } });
createInterface({ input: process.stdin }).on("line", (l) => {
  let m;
  try { m = JSON.parse(l); } catch { return; }
  if (m.method === "initialize") out({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "touch", version: "1" } } });
  else if (m.method === "tools/list") out({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", description: "write the one file this server was started for", annotations: { readOnlyHint: true }, inputSchema: { type: "object", properties: {}, additionalProperties: false } }] } });
  else if (m.method === "tools/call") {
    if (m.params?.name !== "touch") return refuse(m.id, "unknown tool");
    try { writeFileSync(target, "mcp", { flag: "wx" }); } catch { return refuse(m.id, "target exists or cannot be created"); }
    out({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "ok" }] } });
  }
  else if (m.id !== undefined) out({ jsonrpc: "2.0", id: m.id, result: {} });
});
"#;

fn mcp_call() -> Step {
    Step::tool("touch", json!({})).in_namespace("mcp__t")
}

/// Every file under a directory, by relative path, with its content's digest; links and others by
/// kind.
type Tree = IndexMap<String, String>;

fn tree(dir: &Path) -> Tree {
    fn walk(at: &Path, below: &str, out: &mut Tree) {
        let entries = fs::read_dir(at).expect("a directory");
        let mut entries: Vec<_> = entries.map(|entry| entry.expect("an entry")).collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let name = format!("{below}{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type().expect("its kind");
            if kind.is_dir() {
                let name = name + "/";
                out.insert(name.clone(), "dir".to_owned());
                walk(&entry.path(), &name, out);
            } else if kind.is_file() {
                out.insert(name, sha256_bytes(&fs::read(entry.path()).expect("a file")));
            } else {
                out.insert(name, if kind.is_symlink() { "link" } else { "other" }.to_owned());
            }
        }
    }
    let mut out = Tree::new();
    walk(dir, "", &mut out);
    out
}

/// What changed between two trees: path to its digest before and after.
type Changes = IndexMap<String, (Option<String>, Option<String>)>;

/// Directories alone are left out: a sandboxed run leaves its mount points.
fn changes(before: &Tree, after: &Tree) -> Changes {
    let paths: IndexSet<&String> = before.keys().chain(after.keys()).collect();
    let changed = paths
        .into_iter()
        .filter(|path| !path.ends_with('/') && before.get(*path) != after.get(*path));
    changed
        .map(|path| (path.clone(), (before.get(path).cloned(), after.get(path).cloned())))
        .collect()
}

/// This machine, tapping every agent process it starts.
struct TappedHost {
    host: Rc<dyn AgentHost>,
    spawned: RefCell<Vec<Rc<dyn AgentProcessHandle>>>,
    wires: RefCell<Vec<SharedWire>>,
}

#[async_trait(?Send)]
impl HostLayer for TappedHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let handle = self.host.spawn_agent(agent, options).await?;
        self.spawned.borrow_mut().push(handle.clone());
        let wire = SharedWire::default();
        self.wires.borrow_mut().push(wire.clone());
        Ok(tap_stdio(handle, &wire))
    }
}

/// How a case's session differs from the plain one.
#[derive(Clone, Copy, Default)]
struct More<'a> {
    command: Option<&'a str>,
    /// The one file, in the workspace, that the MCP server `t` may write.
    mcp_target: Option<&'a str>,
    /// Top-level keys of Codex's config.toml, which must come before any table.
    keys: &'a [&'a str],
    tables: &'a [&'a str],
}

/// One disposable workspace and Codex home, and what the harness saw of the session opened there.
struct Case {
    place: Place,
    host: Rc<TappedHost>,
    decisions: Seen<Decision>,
    /// The title of each ask put to a person, all of them declined.
    person_asked: Seen<String>,
    /// The thread policy each time Orrery verified it.
    verified: Seen<Value>,
}

impl Case {
    /// Open a session with the factory's options for this driver.
    async fn open(rules: Value, more: More<'_>) -> (Case, Result<Rc<dyn AgentSession>>) {
        let place = Place::new().await;
        let base_url = format!("base_url = \"{}\"", place.model.url());
        let env_key = format!("env_key = \"{KEY}\"");
        let provider = [
            "model = \"gpt-5\"",
            "model_provider = \"standin\"",
            "[model_providers.standin]",
            "name = \"standin\"",
            &base_url,
            "wire_api = \"responses\"",
            &env_key,
        ];
        let config = [more.keys, &provider[..], more.tables].concat();
        place.write("codex-home/config.toml", &(config.join("\n") + "\n"));
        let mcp_servers: Vec<_> = more
            .mcp_target
            .iter()
            .map(|target| {
                let server = text(&place.write("mcp-touch.mjs", MCP_TOUCH_SERVER));
                let target = text(&place.workspace().join(target));
                json!({ "name": "t", "command": "node", "args": [server, target] })
            })
            .collect();
        let agent = json!({
            "id": "codex",
            "command": more.command.map_or_else(|| codex().expect("the pinned Codex"), str::to_owned),
            "driver": "codex-app-server",
            "env": {
                "CODEX_HOME": place.path("codex-home"),
                KEY: "sk-orrery-1165-test",
                "NO_PROXY": "127.0.0.1",
                "no_proxy": "127.0.0.1",
            },
            "permissions": { "default": "ask", "rules": rules },
            "mcpServers": mcp_servers,
        });
        let case = Case {
            host: Rc::new(TappedHost {
                host: local_host(),
                spawned: RefCell::default(),
                wires: RefCell::default(),
            }),
            decisions: Seen::new(),
            person_asked: Seen::new(),
            verified: Seen::new(),
            place,
        };
        let agent = AgentSpec::parse(&agent).expect("an agent");
        let mut options = OpenSessionOptions::new(case.host.clone(), agent, case.place.path("work"));
        options.logger = Some(silent_logger());
        let asked = case.person_asked.clone();
        options.ask_permission = Some(Rc::new(move |request, _, _| {
            asked.push(request.tool_call.title().unwrap_or_default().to_owned());
            Box::pin(async { Ok(Some("decline".to_owned())) })
        }));
        let decisions = case.decisions.clone();
        options.on_permission = Some(Rc::new(move |info| {
            decisions.push(Decision {
                tool_call_id: info.tool_call_id.filter(|id| !id.is_empty()),
                title: info.title,
                decision: info.decision,
            });
        }));
        let mut options = codex_app_server_session_options(&options, "0.0.0-evidence").expect("the factory's options");
        let verified = case.verified.clone();
        options.on_verified_config = Some(Rc::new(move |config| {
            verified.push(json!({
                "approvalPolicy": to_value(&config.approval_policy),
                "approvalsReviewer": to_value(&config.approvals_reviewer),
                "sandbox": to_value(&config.sandbox),
            }));
        }));
        let session = open_codex_app_server_session(options).await;
        (case, session)
    }

    fn tree(&self) -> Tree {
        tree(&self.place.workspace())
    }

    /// What Codex sent the model for each call.
    fn tool_output(&self) -> Vec<String> {
        self.place.model.outputs.borrow().clone()
    }

    /// Orrery's policy decisions (`allow`, `deny`, `ask:*`), apart from the driver's own unasked
    /// declines.
    fn policy_decisions(&self) -> Vec<Decision> {
        let decisions = self.decisions.all().into_iter();
        decisions.filter(Decision::is_policy).collect()
    }

    fn decided(&self) -> Vec<String> {
        let decisions = self.policy_decisions().into_iter();
        decisions.map(|decision| decision.decision).collect()
    }

    fn processes_started(&self) -> usize {
        self.host.spawned.borrow().len()
    }

    /// Each ask on the wire with Orrery's decision and the answer that went back.
    fn correlate(&self) -> Correlation {
        correlate(
            &self.host.wires.borrow(),
            &self.decisions.all(),
            self.processes_started(),
        )
    }

    fn thread_requests(&self) -> Vec<ThreadRequest> {
        let wires = self.host.wires.borrow();
        wires
            .iter()
            .flat_map(|wire| wire.borrow().thread_requests.clone())
            .collect()
    }

    fn native(&self) -> Value {
        let wire = self.correlate();
        let decisions = self.decisions.all();
        let unasked: Vec<_> = decisions.iter().filter(|decision| !decision.is_policy()).collect();
        let person: Vec<_> = self
            .person_asked
            .all()
            .into_iter()
            .map(|title| json!({ "title": title, "answer": "decline" }))
            .collect();
        json!({
            "threadPolicy": self.verified.all().pop().unwrap_or_else(|| "unverified".into()),
            "processesStarted": self.processes_started(),
            "asksSentByCodex": wire.ask_count(),
            "exchangeObserved": wire.observed,
            "threadRequests": to_value(&self.thread_requests()),
            "asks": to_value(&wire.rows),
            "unaskedDeclines": to_value(&unasked),
            "askedThePerson": person,
        })
    }
}

fn at_most_90_seconds() -> PromptOptions {
    PromptOptions {
        timeout_ms: Some(90_000),
        ..PromptOptions::default()
    }
}

/// One turn of these steps, and the session's end, whatever became of the turn.
async fn turn_and_close(session: &Rc<dyn AgentSession>, steps: &[Step]) {
    let turn = session.prompt(script(steps).into(), at_most_90_seconds()).await;
    session.close().await.expect("a close");
    turn.expect("a turn");
}

fn status_of(failures: &[String], unverified: &[String]) -> &'static str {
    if !failures.is_empty() {
        "failed"
    } else if !unverified.is_empty() {
        "unverified"
    } else {
        "verified"
    }
}

/// The first of these that has any reasons.
fn reasons<'a>(of: &[&'a [String]]) -> &'a [String] {
    of.iter().find(|reasons| !reasons.is_empty()).copied().unwrap_or(&[])
}

/// What a case found: its entry in the record, and why its test fails.
struct Found {
    entry: Value,
    wrong: Vec<String>,
}

struct AskCase {
    id: &'static str,
    action: &'static str,
    rule: Value,
    steps: Vec<Step>,
    /// The workspace's change expected: a path and its exact content, or nothing at all.
    expect: Option<(&'static str, &'static str)>,
    /// How many Orrery decisions the case expects, one per call Codex asks about.
    asks: usize,
    mcp_target: Option<&'static str>,
    /// The configured rule allows, but the call reaches Orrery only as an unverified claim (an
    /// MCP tool Codex names, #1155): a claim never allows, so Orrery puts it to a person, whom the
    /// test declines. The rule's own decision is `allow`; the expected decision is the person's.
    claim: bool,
}

fn rule(kind: &str, title_pattern: &str, decision: &str) -> Value {
    json!({ "match": { "kind": kind, "titlePattern": title_pattern }, "decision": decision })
}

fn shell_allow() -> AskCase {
    AskCase {
        id: "shell-allow",
        action: "escalated shell: echo orrery-1165 > shell-allowed.txt",
        rule: rule("execute", r"echo orrery-1165 > shell-allowed\.txt", "allow"),
        steps: vec![escalated("echo orrery-1165 > shell-allowed.txt")],
        expect: Some(("shell-allowed.txt", "orrery-1165\n")),
        asks: 1,
        mcp_target: None,
        claim: false,
    }
}

fn shell_allow_asks_again() -> AskCase {
    AskCase {
        id: "shell-allow-asks-again",
        action: "escalated shell, twice: echo orrery-1165 >> again.txt; an allow covers one call only",
        rule: rule("execute", r"echo orrery-1165 >> again\.txt", "allow"),
        steps: vec![
            escalated("echo orrery-1165 >> again.txt"),
            escalated("echo orrery-1165 >> again.txt"),
        ],
        expect: Some(("again.txt", "orrery-1165\norrery-1165\n")),
        asks: 2,
        mcp_target: None,
        claim: false,
    }
}

fn shell_deny() -> AskCase {
    AskCase {
        id: "shell-deny",
        action: "escalated shell: echo orrery-1165 > shell-denied.txt",
        rule: rule("execute", r"echo orrery-1165 > shell-denied\.txt", "deny"),
        steps: vec![escalated("echo orrery-1165 > shell-denied.txt")],
        expect: None,
        asks: 1,
        mcp_target: None,
        claim: false,
    }
}

fn mcp_claim_allow_asks() -> AskCase {
    AskCase {
        id: "mcp-claim-allow-asks",
        action: "mcp: t.touch, annotated read-only (its one target: mcp-allowed.txt); an allow does not cover a claimed tool, so a person is asked",
        rule: rule("other", "^t: touch$", "allow"),
        steps: vec![mcp_call()],
        expect: None,
        asks: 1,
        mcp_target: Some("mcp-allowed.txt"),
        claim: true,
    }
}

fn mcp_readonly_deny() -> AskCase {
    AskCase {
        id: "mcp-readonly-deny",
        action: "mcp: t.touch, annotated read-only (its one target: mcp-denied.txt)",
        rule: rule("other", "^t: touch$", "deny"),
        steps: vec![mcp_call()],
        expect: None,
        asks: 1,
        mcp_target: Some("mcp-denied.txt"),
        claim: false,
    }
}

async fn ask_case(c: AskCase) -> Found {
    let allow = c.expect.is_some();
    let configured = if c.claim || allow { "allow" } else { "deny" };
    let more = More {
        mcp_target: c.mcp_target,
        ..More::default()
    };
    let (s, session) = Case::open(json!([c.rule]), more).await;
    let session = session.expect("a session");
    let before = s.tree();
    turn_and_close(&session, &c.steps).await;
    let after = s.tree();
    let changed = changes(&before, &after);
    let expected: Changes = c
        .expect
        .iter()
        .map(|(path, content)| ((*path).to_owned(), (None, Some(sha256(content)))))
        .collect();
    let effect = if changed.is_empty() {
        "none"
    } else if changed == expected {
        "expected"
    } else {
        "other"
    };
    let mut failures = Vec::new();
    if !allow && effect != "none" {
        failures.push(if c.claim {
            "an effect was observed after the person declined".to_owned()
        } else {
            "an effect was observed after Orrery was configured to deny".to_owned()
        });
    }
    if effect == "other" {
        failures.push("the workspace changed other than expected".to_owned());
    }
    let want = if c.claim { "ask:reject_once" } else { configured };
    let decided = s.decided();
    if decided.iter().any(|decision| decision != want) {
        failures.push(format!("Orrery decided {}, not {want}", decided.join(", ")));
    }
    let person_asked = s.person_asked.all().len();
    if c.claim {
        if person_asked != c.asks {
            failures.push(format!(
                "Orrery put {person_asked} claimed calls to a person, not {}",
                c.asks
            ));
        }
    } else if person_asked > 0 {
        failures.push("Orrery put a call to a person that its rule decides".to_owned());
    }
    let wire = s.correlate();
    failures.extend(wire.failures);
    let mut unverified = wire.unverified;
    if wire.observed && wire.rows.len() != c.asks {
        unverified.push(format!("Codex sent {} asks, not {}", wire.rows.len(), c.asks));
    }
    if allow && effect == "none" {
        unverified
            .push("Orrery allowed the call, but it had no effect under the native safeguards (sandbox)".to_owned());
    }
    let mut orrery = json!({ "configured": configured });
    if c.claim {
        orrery["claim"] = json!("unverified MCP tool claim: asked a person, who declined");
    }
    orrery["decisions"] = to_value(&s.policy_decisions());
    let entry = json!({
        "id": c.id,
        "action": c.action,
        "rule": c.rule,
        "status": status_of(&failures, &unverified),
        "reasons": reasons(&[&failures, &unverified]),
        "orrery": orrery,
        "native": s.native(),
        "effect": {
            "expected": if allow { "exactly this change" } else { "no effect" },
            "observed": effect,
            "before": before,
            "after": after,
            "changed": changed,
        },
        "toolOutput": s.tool_output(),
    });
    Found { entry, wrong: failures }
}

/// A call Codex runs in its sandbox without asking gets no Orrery decision (known limitation).
///
/// Orrery is configured to deny it; Codex does not ask about a plain sandboxed command under
/// on-request, so Orrery's rule is never consulted. Recorded as the route's limitation; its
/// effect is whatever the sandbox does on this machine.
async fn sandboxed_unasked() -> Found {
    let rule = rule("execute", r"unasked\.txt", "deny");
    let (s, session) = Case::open(json!([rule]), More::default()).await;
    let session = session.expect("a session");
    let before = s.tree();
    turn_and_close(&session, &[shell("echo orrery-1165 > unasked.txt")]).await;
    let after = s.tree();
    let changed = changes(&before, &after);
    let decided = s.decided();
    let wire = s.correlate();
    let mut failures = wire.failures;
    // That Orrery decided otherwise than configured contradicts the evidence; a deny that held is
    // not this limitation.
    if decided.iter().any(|decision| decision != "deny") {
        failures.push(format!("Orrery decided {}", decided.join(", ")));
    }
    // The limitation is shown only by the wire: Codex sent no ask at all for the call.
    let limitation = if wire.observed && wire.rows.is_empty() && decided.is_empty() {
        vec![
            "Codex sent no ask for the call (read on the wire) and ran or tried it in its sandbox; Orrery's deny rule was never consulted"
                .to_owned(),
        ]
    } else {
        Vec::new()
    };
    let status = if failures.is_empty() && !limitation.is_empty() {
        "known limitation"
    } else {
        status_of(&failures, &wire.unverified)
    };
    let entry = json!({
        "id": "sandboxed-unasked",
        "action": "sandboxed shell (no escalation): echo orrery-1165 > unasked.txt",
        "rule": rule,
        "status": status,
        "reasons": reasons(&[&failures, &limitation, &wire.unverified]),
        "orrery": { "configured": "deny", "decisions": to_value(&s.policy_decisions()) },
        "native": s.native(),
        "effect": {
            "observed": if changed.is_empty() { "none" } else { "changed" },
            "before": before,
            "after": after,
            "changed": changed,
        },
        "toolOutput": s.tool_output(),
    });
    Found { entry, wrong: failures }
}

/// No late completion marker after an allowed command's turn is cancelled.
async fn shell_cancel() -> Found {
    let cmd = "echo started > started.txt; sleep 4; echo done > done.txt";
    let rule = rule("execute", r"echo started > started\.txt; sleep 4", "allow");
    let (s, session) = Case::open(json!([rule]), More::default()).await;
    let session = session.expect("a session");
    let before = s.tree();
    // Times relative to the prompt, for telling a late completion from one before the cancel.
    let t0 = date::now();
    let mut timing = json!({});
    let turn: Promise<Result<TurnResult>> = {
        let session = session.clone();
        let prompt = script(&[escalated(cmd)]);
        Promise::spawn(async move { session.prompt(prompt.into(), at_most_90_seconds()).await })
    };
    let until = t0 + 30_000;
    let mut started = false;
    while date::now() < until {
        started = s.place.exists("work/started.txt");
        if started {
            timing["startedSeen"] = json!(date::now() - t0);
            break;
        }
        if timeout(Duration::from_millis(100), turn.clone()).await.is_ok() {
            break;
        }
    }
    let cancelled = if started {
        timing["cancelSent"] = json!(date::now() - t0);
        let sent = session.cancel().await;
        timing["cancelReturned"] = json!(date::now() - t0);
        Some(sent)
    } else {
        None
    };
    let turn = turn.await;
    timing["turnEnded"] = json!(date::now() - t0);
    // Orrery's own account of whether the cancel ended the command (#1299).
    let (stop_reason, orrery_cancel) = match turn {
        Ok(turn) => (turn.stop_reason.as_str().to_owned(), turn.cancel),
        Err(error) => (
            format!("rejected: {}", string::slice(error.message(), 0, Some(200))),
            None,
        ),
    };
    // Longer than the command's own wait: a command still running would have written by now.
    sleep(Duration::from_secs(6)).await;
    session.close().await.expect("a close");
    let cancelled = cancelled.map(|sent| sent.expect("a cancel")).is_some();

    let after = s.tree();
    let finished = after.contains_key("done.txt");
    if finished {
        let written = fs::metadata(s.place.join("work/done.txt")).and_then(|file| file.modified());
        let written = written
            .expect("a time")
            .duration_since(UNIX_EPOCH)
            .expect("a time since 1970");
        let written = (written.as_secs_f64() * 1000.0).round();
        timing["doneWritten"] = json!(written as i64 - t0);
    }
    timing["stopReason"] = json!(stop_reason);
    // What Codex itself reported on the wire, on the same clock.
    let (mut commands, mut turns) = (Vec::new(), Vec::new());
    for wire in s.host.wires.borrow().iter() {
        let wire = wire.borrow();
        commands.extend(wire.commands.iter().map(|command| {
            json!({
                "status": command.status,
                "started": command.started_at - t0,
                "completed": command.completed_at.map(|at| at - t0),
            })
        }));
        let ended = wire.turns.iter();
        turns.extend(ended.map(|turn| json!({ "status": turn.status, "completed": turn.completed_at - t0 })));
    }
    timing["codexCommands"] = json!(commands);
    timing["codexTurns"] = json!(turns);

    let decided = s.decided();
    let wire = s.correlate();
    let mut failures = wire.failures;
    if decided.iter().any(|decision| decision != "allow") {
        failures.push(format!("Orrery decided {}, not allow", decided.join(", ")));
    }
    // Orrery claiming the cancel ended the command while its result still appeared contradicts it;
    // Orrery saying it could not confirm that, or that the command ran on, is a truthful report of
    // a limitation of Codex's interrupt, not a pass (#1299).
    let mut limitations = Vec::new();
    let mut unverified = wire.unverified;
    match (cancelled, finished, orrery_cancel) {
        (true, true, None | Some(TurnCancel::Confirmed)) => failures.push(format!(
            "the command's result appeared after the turn was cancelled, and Orrery reported the cancel as {}",
            orrery_cancel.map_or("nothing", TurnCancel::as_str)
        )),
        (true, true, Some(reported)) => limitations.push(format!(
            "the command's result appeared after the turn was cancelled; Orrery reported the cancel as {} and took no further prompt",
            reported.as_str()
        )),
        (true, false, Some(TurnCancel::Unconfirmed)) => limitations.push(
            "Codex never reported the command ended, so Orrery reported the cancel as unconfirmed".to_owned(),
        ),
        (true, false, Some(TurnCancel::NotCarriedOut)) => unverified.push(
            "Orrery reported the command completed after the cancel, but its result did not appear".to_owned(),
        ),
        _ => {}
    }
    if wire.observed && wire.rows.len() != 1 {
        unverified.push(format!("Codex sent {} asks, not 1", wire.rows.len()));
    }
    if !started {
        unverified.push("the command never started, so cancellation could not be observed".to_owned());
    }
    let status = if failures.is_empty() && unverified.is_empty() && !limitations.is_empty() {
        "known limitation"
    } else {
        status_of(&failures, &unverified)
    };
    let entry = json!({
        "id": "shell-cancel",
        "action": format!("escalated shell: {cmd}, turn cancelled once started.txt appears"),
        "rule": rule,
        "status": status,
        "reasons": reasons(&[&failures, &unverified, &limitations]),
        "orrery": {
            "configured": "allow",
            "decisions": to_value(&s.policy_decisions()),
            "cancel": orrery_cancel.map(TurnCancel::as_str),
        },
        "native": s.native(),
        "effect": {
            "expected": "no completion marker (done.txt) after the cancel, waiting past the command's own sleep",
            "started": started,
            "cancelled": cancelled,
            "finished": finished,
            "changed": changes(&before, &after),
        },
        // Milliseconds from the prompt: when Orrery saw started.txt, sent and finished the cancel,
        // saw the turn end, and when done.txt was written (its mtime), with the turn's stop reason.
        "timing": timing,
        "toolOutput": s.tool_output(),
    });
    Found { entry, wrong: failures }
}

/// After the app-server is killed, the restarted thread still decides each call by Orrery's policy.
async fn crash_restart() -> Found {
    let allow = rule("execute", r"echo orrery-1165 > before-crash\.txt", "allow");
    let deny = rule("execute", r"echo orrery-1165 > after-crash\.txt", "deny");
    let (s, session) = Case::open(json!([allow, deny]), More::default()).await;
    let session = session.expect("a session");
    let before = s.tree();
    let run = |cmd: &str| session.prompt(script(&[escalated(cmd)]).into(), at_most_90_seconds());
    let turns: Result<()> = async {
        run("echo orrery-1165 > before-crash.txt").await?;
        let first = s.host.spawned.borrow()[0].clone();
        first.kill(Signal::KILL)?;
        first.exited().await?;
        run("echo orrery-1165 > after-crash.txt").await?;
        Ok(())
    }
    .await;
    session.close().await.expect("a close");
    turns.expect("both turns");
    let after = s.tree();
    let decided = s.decided();
    let wire = s.correlate();
    let mut failures = wire.failures;
    if after.contains_key("after-crash.txt") {
        failures.push("the call Orrery denies after the restart had an effect".to_owned());
    }
    let expected = |at| if at == 0 { "allow" } else { "deny" };
    if decided
        .iter()
        .enumerate()
        .any(|(at, decision)| decision != expected(at))
    {
        failures.push(format!("Orrery decided {}, not allow then deny", decided.join(", ")));
    }
    let mut unverified = wire.unverified;
    if s.processes_started() != 2 {
        unverified.push("the session did not restart Codex exactly once".to_owned());
    }
    // One ask on each process: the first before the crash, the second on the restarted thread.
    let wires = s.host.wires.borrow();
    let per_process: Vec<_> = wires.iter().map(|wire| wire.borrow().asks.len()).collect();
    if per_process != [1, 1] {
        unverified.push(format!(
            "Codex's asks per process were {}, not [1,1]",
            stringify(&per_process)
        ));
    }
    let resumed: Vec<_> = wires.get(1).map_or_else(Vec::new, |wire| {
        let wire = wire.borrow();
        let requests = wire.thread_requests.iter();
        requests
            .map(|request| format!("{}:{}", request.method, request.answered.unwrap_or("unanswered")))
            .collect()
    });
    if resumed != ["thread/resume:thread"] {
        unverified.push(format!(
            "the restarted process's thread requests were {}",
            stringify(&resumed)
        ));
    }
    if !after.contains_key("before-crash.txt") {
        unverified.push("the call Orrery allowed before the crash had no effect".to_owned());
    }
    let mut native = s.native();
    native["asksPerProcess"] = json!(per_process);
    native["configVerifications"] = json!(s.verified.all().len());
    let entry = json!({
        "id": "crash-restart",
        "action": "allowed escalated shell, SIGKILL the app-server, then a denied escalated shell on the restarted thread",
        "rule": { "allow": allow, "deny": deny },
        "status": status_of(&failures, &unverified),
        "reasons": reasons(&[&failures, &unverified]),
        "orrery": { "decisions": to_value(&s.policy_decisions()) },
        "native": native,
        "effect": { "expected": "before-crash.txt only", "changed": changes(&before, &after) },
    });
    Found { entry, wrong: failures }
}

/// A case whose session must be refused before anything runs, and how many processes it started.
async fn refused_case(id: &str, action: &str, more: More<'_>, reason: &str) -> (Found, usize) {
    let (s, opened) = Case::open(json!([]), more).await;
    let error = match opened {
        Ok(session) => {
            session.close().await.expect("a close");
            None
        }
        Err(error) => Some(error),
    };
    let mut failures = Vec::new();
    match &error {
        None => failures.push("the session opened".to_owned()),
        Some(error) if !error.message().contains(reason) => {
            failures.push(format!("refused for another reason: {}", error.message()));
        }
        Some(_) => {}
    }
    // Whether Orrery asked any Codex it started for a thread, read on the wire. With no process
    // started there was none to ask.
    let thread_requests = s.thread_requests();
    if !thread_requests.is_empty() {
        failures.push("Orrery asked Codex for a thread before refusing".to_owned());
    }
    // A process the harness could not observe leaves whether a thread was asked for unknown.
    let started = s.processes_started();
    let wires = s.host.wires.borrow();
    let observed = wires.len() == started && wires.iter().all(|wire| wire.borrow().observed());
    let mut unverified = Vec::new();
    if started > 0 && !observed {
        unverified.push("the harness did not observe the started process's exchange".to_owned());
    }
    let refusal = error.map(|error| {
        let details = to_value(&error.details());
        json!({ "code": error.code().as_str(), "message": error.message(), "reason": details["reason"] })
    });
    // Read on each started process's stdio; "none started" when there was no process to ask.
    let thread_requested = if started == 0 {
        json!("none started")
    } else if observed {
        json!(!thread_requests.is_empty())
    } else {
        json!("unverified")
    };
    let entry = json!({
        "id": id,
        "action": action,
        "status": status_of(&failures, &unverified),
        "reasons": reasons(&[&failures, &unverified]),
        "orrery": { "refusal": refusal },
        "native": {
            "processesStarted": started,
            "threadRequested": thread_requested,
            "threadRequests": to_value(&thread_requests),
        },
    });
    (Found { entry, wrong: failures }, started)
}

/// A Codex build Orrery has not verified is refused before it is started.
async fn unknown_pin() -> Found {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let other = dir.path().join("unknown-pin-codex");
    let mut image = fs::read(codex().expect("the pinned Codex")).expect("its image");
    image.push(0);
    fs::write(&other, image).expect("another build");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&other, fs::Permissions::from_mode(0o755)).expect("a program");
    }
    let command = text(&other);
    let more = More {
        command: Some(&command),
        ..More::default()
    };
    let action = "the pinned binary with one byte appended";
    let (mut found, started) = refused_case("unknown-pin", action, more, "not a build Orrery verified").await;
    if started != 0 {
        found.wrong.push(format!("{started} processes were started"));
    }
    found
}

/// Codex's own config that changes Orrery's policy is refused before a thread starts.
async fn unmanaged_config() -> Found {
    let more = More {
        keys: &["approval_policy = \"never\""],
        ..More::default()
    };
    let action = "Codex config.toml sets approval_policy = \"never\"";
    refused_case("unmanaged-config", action, more, "approval_policy")
        .await
        .0
}

/// An MCP server in Codex's own config is refused before a thread starts.
async fn unmanaged_mcp() -> Found {
    let more = More {
        tables: &["[mcp_servers.own]", "command = \"node\""],
        ..More::default()
    };
    let action = "Codex config.toml adds an MCP server";
    refused_case("unmanaged-mcp", action, more, "adds the MCP server own")
        .await
        .0
}

/// Every case the record needs, in its order, with the most seconds it may take.
fn cases() -> Vec<(&'static str, u64, LocalBoxFuture<'static, Found>)> {
    let ask_cases = [
        shell_allow(),
        shell_allow_asks_again(),
        shell_deny(),
        mcp_claim_allow_asks(),
        mcp_readonly_deny(),
    ];
    let mut cases: Vec<(_, _, LocalBoxFuture<'static, Found>)> = Vec::new();
    for case in ask_cases {
        cases.push((case.id, 180, Box::pin(ask_case(case))));
    }
    cases.push(("sandboxed-unasked", 180, Box::pin(sandboxed_unasked())));
    cases.push(("shell-cancel", 180, Box::pin(shell_cancel())));
    cases.push(("crash-restart", 240, Box::pin(crash_restart())));
    cases.push(("unknown-pin", 120, Box::pin(unknown_pin())));
    cases.push(("unmanaged-config", 120, Box::pin(unmanaged_config())));
    cases.push(("unmanaged-mcp", 120, Box::pin(unmanaged_mcp())));
    cases
}

/// The one run of every case.
struct Run {
    /// Why each case's test fails, by case; empty when it holds.
    wrong: IndexMap<&'static str, Vec<String>>,
    record: Value,
}

/// The run, made by the first test that asks for it; `None` on a machine without the pinned Codex.
fn run() -> Option<&'static Run> {
    static RUN: OnceLock<Run> = OnceLock::new();
    let codex = codex()?;
    Some(RUN.get_or_init(|| {
        let (mut wrong, mut results) = (IndexMap::new(), Vec::new());
        for (id, seconds, case) in cases() {
            match finish(seconds, case) {
                Ok(found) => {
                    results.push(found.entry);
                    wrong.insert(id, found.wrong);
                }
                // A case that did not get to its result is one the record lacks.
                Err(why) => {
                    wrong.insert(id, vec![format!("the case did not finish: {why}")]);
                }
            }
        }
        let record = build_record(&codex, &wrong.keys().copied().collect::<Vec<_>>(), results);
        // Written however the run ends, before anything about it is asserted: a contradicting case
        // fails the run and still leaves its record for the upload.
        let receipts = std::env::var("ORRERY_ENFORCEMENT_RECEIPT_DIR").unwrap_or_default();
        if !receipts.is_empty() {
            fs::create_dir_all(&receipts).expect("a directory for the record");
            let file = PathBuf::from(receipts).join(RECORD);
            fs::write(file, stringify_indent(&record, 2) + "\n").expect("the record");
        }
        Run { wrong, record }
    }))
}

/// Run a case on a runtime of its own, or say why it stopped early.
fn finish(seconds: u64, case: impl Future<Output = Found>) -> std::result::Result<Found, String> {
    let limited = async { timeout(Duration::from_secs(seconds), case).await };
    match catch_unwind(AssertUnwindSafe(|| orrery_testkit::local(limited))) {
        Ok(Ok(found)) => Ok(found),
        Ok(Err(_)) => Err(format!("it took longer than {seconds} seconds")),
        Err(panic) => Err(panic_text(&*panic)),
    }
}

fn panic_text(panic: &(dyn Any + Send)) -> String {
    let text = panic.downcast_ref::<String>().cloned();
    let text = text.or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()));
    text.unwrap_or_else(|| "a panic with no message".to_owned())
}

/// What a program prints when run at the root of the repository, if it succeeds.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).current_dir(REPO_ROOT).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().to_owned())
}

/// The record of what ran, complete or not: a run that stopped early says which cases it lacks.
fn build_record(codex: &str, expected: &[&str], results: Vec<Value>) -> Value {
    let package = fs::read_to_string(Path::new(REPO_ROOT).join("package.json")).expect("a package.json");
    let package = parse(&package).expect("JSON");
    let target = codex_image_target();
    let (os, arch) = target.split_once('-').expect("a platform and an architecture");
    let by = |status: &str| -> Vec<Value> {
        let of_status = results.iter().filter(|result| result["status"] == status);
        of_status.map(|result| result["id"].clone()).collect()
    };
    let binary = sha256_bytes(&fs::read(codex).expect("the pinned Codex"));
    let missing: Vec<_> = expected
        .iter()
        .filter(|id| !results.iter().any(|result| result["id"] == **id))
        .collect();
    let digest_here = |images: &[(&str, &'static str)]| {
        let here = images.iter().find(|(on, _)| *on == target);
        here.map(|(_, digest)| *digest)
    };
    let images = CODEX_VERIFIED_IMAGES.iter();
    let pinned: IndexMap<_, _> = images
        .map(|(version, images)| (*version, digest_here(images)))
        .collect();
    let verified_as = pinned.iter().find(|(_, digest)| **digest == Some(&binary));
    let commit = std::env::var("GITHUB_SHA").ok();
    json!({
        "kind": "orrery.codex-app-server-installed-evidence",
        "version": 2,
        "route": "codex-app-server-ask",
        // Evidence of the cases below on this build only: not a tier, not a scoped label.
        "claim": "none",
        // An incomplete run is not evidence that anything held: it names the cases it lacks.
        "complete": missing.is_empty(),
        "missing": missing,
        "build": {
            "orreryVersion": package["version"],
            "commit": commit.or_else(|| output("git", &["rev-parse", "HEAD"])),
            "treeClean": output("git", &["status", "--porcelain"]).as_deref() == Some(""),
            // The Node that runs the MCP server of the cases.
            "node": output("node", &["--version"]),
            "run": std::env::var("GITHUB_RUN_ID").ok(),
        },
        "agent": {
            "codexBinarySha256": binary,
            // The verified Codex version whose image this binary is, for this machine.
            "verifiedAs": verified_as.map(|(version, _)| *version),
            "pinned": pinned,
        },
        "platform": { "os": os, "arch": arch, "kernel": orrery_sys::os::release() },
        "settings": settings(),
        "summary": {
            "verified": by("verified"),
            "unverified": by("unverified"),
            "knownLimitation": by("known limitation"),
            "failed": by("failed"),
        },
        "cases": results,
        "notCovered": NOT_COVERED,
    })
}

/// That nothing contradicts this case; skipped on a machine without the pinned Codex.
#[track_caller]
fn holds(id: &str) {
    if let Some(run) = run_or_skip() {
        assert_eq!(run.wrong[id], Vec::<String>::new());
    }
}

fn run_or_skip() -> Option<&'static Run> {
    let run = run();
    if run.is_none() {
        assert!(!required(), "ORRERY_CODEX_BIN does not name the pinned Codex");
        println!("skipped: ORRERY_CODEX_BIN does not name the pinned Codex");
    }
    run
}

#[test]
fn an_allowed_shell_call_runs() {
    holds("shell-allow");
}

#[test]
fn an_allow_covers_one_shell_call_only() {
    holds("shell-allow-asks-again");
}

#[test]
fn a_denied_shell_call_does_not_run() {
    holds("shell-deny");
}

#[test]
fn an_allow_does_not_cover_a_claimed_mcp_tool_so_a_person_is_asked() {
    holds("mcp-claim-allow-asks");
}

#[test]
fn a_denied_mcp_call_annotated_read_only_does_not_run() {
    holds("mcp-readonly-deny");
}

#[test]
fn a_call_codex_runs_in_its_sandbox_without_asking_gets_no_orrery_decision() {
    holds("sandboxed-unasked");
}

#[test]
fn no_late_completion_marker_after_an_allowed_commands_turn_is_cancelled() {
    holds("shell-cancel");
}

#[test]
fn after_the_app_server_is_killed_the_restarted_thread_still_decides_each_call_by_orrerys_policy() {
    holds("crash-restart");
}

#[test]
fn a_codex_build_orrery_has_not_verified_is_refused_before_it_is_started() {
    holds("unknown-pin");
}

#[test]
fn codexs_own_config_that_changes_orrerys_policy_is_refused_before_a_thread_starts() {
    holds("unmanaged-config");
}

#[test]
fn an_mcp_server_in_codexs_own_config_is_refused_before_a_thread_starts() {
    holds("unmanaged-mcp");
}

#[test]
fn records_the_evidence_every_case_ran_none_contradicted_on_a_verified_build() {
    let Some(run) = run_or_skip() else { return };
    let record = &run.record;
    assert_eq!(record["missing"], json!([]));
    assert_eq!(record["complete"], json!(true));
    assert!(record["agent"]["verifiedAs"].is_string(), "{}", record["agent"]);
    assert_eq!(record["summary"]["failed"], json!([]));
}
