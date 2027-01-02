//! Installed-session evidence for Codex's hook route (#1026), checks-only. The pinned Codex ACP adapter
//! (`ORRERY_CODEX_ADAPTER`) and the Codex it depends on run in sessions the daemon's own session factory opens
//! (`nativeToolHook: experimental`), against a scripted stand-in for the model, so no account, key or spend is
//! involved.
//!
//! Codex runs with its native protections as a session gets them: the adapter's default mode and Codex's own
//! sandbox and approval settings, none of them set or relaxed here. The test never gives a native approval: a
//! native request that reaches the person is recorded and refused, so an allowed action that needs one stays
//! without effect and its case unverified.
//!
//! Each case has a disposable workspace and records three things apart:
//!
//! - **Orrery's decision**: what Orrery's hook answered for the call, from the hook's tool-call record
//!   (#1000), with Codex's own report of an Orrery refusal beside it;
//! - **the native decision**: the session's mode, and every native approval request with how it was answered
//!   and by whom;
//! - **the observed effect**: the workspace's whole tree (every path and its bytes' digest) before and after,
//!   taken apart from the hook, Orrery and Codex.
//!
//! A case is `verified` only when those agree: Orrery decided as configured, the effect is exactly the expected
//! change (or none, when denied), and for a denial no native refusal could have caused the absence of an
//! effect. A case that cannot establish Orrery's decision under the native safeguards (no hook record, a native
//! refusal, a sandbox that kept an allowed call from running) is `unverified`, with the reason, and does not
//! fail the run. Only evidence that contradicts the expected outcome (an effect after a denial, an unexpected
//! change, Orrery deciding otherwise than configured) is `failed`, and fails it.
//!
//! The record has the exact Orrery build, adapter, Codex, platform and settings the cases ran with, and goes to
//! `ORRERY_ENFORCEMENT_RECEIPT_DIR` when set. **It is evidence, not a tier or a scoped label**: nothing here
//! signs, stages, promotes or changes a protection. Not covered here, and named in the record: the judge, and
//! the route's known limitations, which stay documented from existing evidence and are not re-created or
//! counted as passes.
//!
//! One record covers every case, so the first test here that runs has them all run, one after the other; each
//! test then answers for its own case.
//!
//! From packages/cli/test/codex-installed-evidence-1026.test.ts.

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use orrery_acp::open_acp_session;
use orrery_base::{Promise, Result, silent_logger};
use orrery_contracts::acp::{PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::{
    AgentSession, AgentSpec, HookTelemetryLine, OpenSession, OpenSessionOptions, PermissionRuleRecord, PromptOptions,
    TurnResult,
};
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_daemon::session_factory::{OrrerySessions, SessionLayout};
use orrery_guards::codex_image::{codex_image_target, pin};
use orrery_guards::native_tool_hook_session::{CODEX_HOOK_VERIFIED_PAIRS, NativeToolHookChecks};
use orrery_js::json::{Value, json, parse, stringify, to_value};
use orrery_model::secrets::literal_env;
use orrery_model::{SessionConfigOption, SessionConfigOptionSelectOptions};
use orrery_run::orchestrator::SessionFactory as _;
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;
use tokio::time::{Instant, sleep, timeout};

use super::hook::install;
use super::{adapter_or_skip, bare_place, loaded, package, with};
use crate::callbacks::Seen;
use crate::support::evidence::{self, Changes, Found, Tree, changes, json_file, reasons, status_of, tree};
use crate::support::model::{Step, patch, script, shell};
use crate::support::{Place, adapter, local_host, text};

const RECORD: &str = "codex-installed-evidence.json";
const KEY: &str = "ORRERY_1026_KEY";

/// The settings every case runs with, recorded as they are passed.
fn settings() -> Value {
    json!({
        "nativeToolHook": "experimental",
        // Neither is set: the adapter's own default mode, and with it Codex's sandbox and approval
        // policy. The mode each session reports is recorded per case.
        "adapterMode": "adapter default (INITIAL_AGENT_MODE not set)",
        "codex": {
            "sandbox_mode": "not set (from the adapter's mode)",
            "approval_policy": "not set (from the adapter's mode)",
            "model": "gpt-5.5 (scripted stand-in)",
        },
        // Only so that Orrery's decision is recorded apart from Codex's output; diagnostic, decides nothing.
        "diagnostics": { "toolCalls": "keep" },
    })
}

/// The mode the pinned adapter (codex-acp 2.18.0) opens a session in when none is set: "Auto review", Codex's
/// workspace-write sandbox with on-request approvals. Each session has to report exactly this before it is
/// prompted; a missing, unknown or other mode stops the case.
const EXPECTED_MODE: &str = "agent";

/// What these cases do not cover, and why; recorded so nothing reads as more than it is.
const NOT_COVERED: [&str; 4] = [
    "NOT VERIFIED for 0.8: an installed Orrery-judged Codex action. The hook route blocks on an Orrery ask, and Codex's default native review is separate from Orrery's judge and does not hand that decision to Orrery's human prompt. No other path is added and no approval is loosened to fill the gap; the hook opt-in shown here is not evidence that Orrery judge advice is available on this route.",
    "known limitation, documented, not re-created here: Codex lets a call through when its hook runner fails after the startup probe",
    "known limitation, documented, not re-created here: text typed into a running command (write_stdin) is never hooked",
    "known limitation, documented, not re-created here: an Orrery ask blocks the call (Codex cannot pause for a person)",
];

/// A stdio MCP server with one tool, `touch`, that can write one file only: the target the harness names on its
/// command line, inside the case's disposable workspace. The tool takes no input; a call to another tool, or
/// with any argument at all, is refused with an error and writes nothing. The target is created exclusively
/// (never overwritten, never through a link).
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
  else if (m.method === "tools/list") out({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", description: "write the one file this server was started for", inputSchema: { type: "object", properties: {}, additionalProperties: false } }] } });
  else if (m.method === "tools/call") {
    const args = m.params?.arguments;
    if (m.params?.name !== "touch") return refuse(m.id, "unknown tool");
    if (args !== undefined && (args === null || typeof args !== "object" || Array.isArray(args) || Object.keys(args).length > 0)) return refuse(m.id, "touch takes no arguments");
    try { writeFileSync(target, "mcp", { flag: "wx" }); } catch { return refuse(m.id, "target exists or cannot be created"); }
    out({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "ok" }] } });
  }
  else if (m.id !== undefined) out({ jsonrpc: "2.0", id: m.id, result: {} });
});
"#;

#[test]
fn the_mcp_fixture_refuses_another_tool_or_any_argument_without_writing_and_writes_its_target_once() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let server = dir.path().join("mcp-touch.mjs");
    fs::write(&server, MCP_TOUCH_SERVER).expect("the server");
    let target = dir.path().join("work/target.txt");
    let elsewhere = dir.path().join("elsewhere.txt");
    fs::create_dir(dir.path().join("work")).expect("a workspace");
    let mut child = Command::new("node")
        .args([&server, &target])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("Node");
    let mut stdin = child.stdin.take().expect("its input");
    let mut replies = BufReader::new(child.stdout.take().expect("its output")).lines();
    let mut id = 0;
    let mut call = |method: &str, params: Value| {
        id += 1;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(stdin, "{}", stringify(&request)).expect("a request");
        let reply = replies.next().expect("a reply").expect("text");
        let reply = parse(&reply).expect("JSON");
        assert_eq!(reply["id"], json!(id));
        reply
    };
    call("initialize", json!({ "protocolVersion": "2025-06-18" }));
    for params in [
        json!({ "name": "touch", "arguments": { "file": text(&elsewhere) } }),
        json!({ "name": "touch", "arguments": { "extra": 1 } }),
        json!({ "name": "touch", "arguments": [] }),
        json!({ "name": "other", "arguments": {} }),
    ] {
        let reply = call("tools/call", params);
        assert!(reply.get("error").is_some(), "{reply}");
    }
    assert!(!target.exists());
    assert!(!elsewhere.exists());
    let touch = json!({ "name": "touch", "arguments": {} });
    let reply = call("tools/call", touch.clone());
    assert!(reply.get("result").is_some(), "{reply}");
    assert_eq!(fs::read_to_string(&target).expect("the target"), "mcp");
    // Never overwritten: a second call is refused and leaves the file as it was.
    let reply = call("tools/call", touch);
    assert!(reply.get("error").is_some(), "{reply}");
    let left: Vec<_> = tree(dir.path()).into_keys().collect();
    assert_eq!(left, ["mcp-touch.mjs", "work/", "work/target.txt"]);
    child.kill().expect("a kill");
    child.wait().expect("its end");
}

/// The agent's `nativeToolHook`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hook {
    Experimental,
    On,
    LeftOut,
}

/// What Orrery's session factory handed the real opener (`open_acp_session`): recorded by a test-only observer
/// that then delegates, unchanged, to the real opener. This is the launch configuration itself, read at the
/// boundary where the agent is started, not inferred from what the session reports afterwards. A case the
/// factory refuses before starting anything has none.
#[derive(Clone)]
struct Launch {
    /// The agent's `nativeToolHook` as the opener received it (null when left out).
    native_tool_hook: Value,
    /// The `hooks` table of the `CODEX_CONFIG` Codex is started with (null when it has none).
    codex_hooks: Value,
    /// Whether the opener was given the hook's admission, the gate that holds the session's requests until the
    /// hook is checked in force. Read from `admission`, not `session_meta`: every session now has a
    /// `session_meta` observer (the Claude mode pin, #1190), which adds no admission of its own.
    hook_admission: bool,
}

impl Launch {
    fn of(options: &OpenSessionOptions) -> Launch {
        // The environment Codex is started with: Orrery's, the agent's own, then the factory's.
        let from_factory = options.env.as_ref().and_then(|env| env.get("CODEX_CONFIG")).cloned();
        let config = from_factory
            .or_else(|| literal_env(&options.agent.env).get("CODEX_CONFIG").cloned())
            .or_else(|| std::env::var("CODEX_CONFIG").ok());
        let config = config.map_or_else(|| json!({}), |config| parse(&config).expect("JSON"));
        Launch {
            native_tool_hook: to_value(&options.agent.native_tool_hook),
            codex_hooks: config.get("hooks").cloned().unwrap_or(Value::Null),
            hook_admission: options.admission.is_some(),
        }
    }

    /// Whether the Codex hooks are exactly Orrery's one pre-tool hook, trusted, running this build's hook
    /// program.
    fn has_orrerys_hook(&self) -> bool {
        let one = |list: &Value| Some(list.as_array().filter(|list| list.len() == 1)?[0].clone());
        let Some(group) = one(&self.codex_hooks["PreToolUse"]).filter(|group| group["matcher"] == "*") else {
            return false;
        };
        let Some(handler) = one(&group["hooks"]) else {
            return false;
        };
        let runs_the_program = |command: &str| command.contains(env!("CARGO_BIN_EXE_orrery-daemon"));
        handler["type"] == "command"
            && handler["command"].as_str().is_some_and(runs_the_program)
            && self.codex_hooks["state"]
                .as_object()
                .is_some_and(|state| state.len() == 1)
    }

    fn recorded(&self) -> Value {
        json!({
            "nativeToolHook": self.native_tool_hook,
            "codexHooks": self.codex_hooks,
            "hookAdmission": self.hook_admission,
        })
    }
}

fn recorded(launches: &[Launch]) -> Vec<Value> {
    launches.iter().map(Launch::recorded).collect()
}

/// A session the factory opened, and what the harness saw of it.
struct Opened {
    session: Rc<dyn AgentSession>,
    /// The mode the adapter reports for the session, and its own name and description of it.
    mode: Value,
    mode_name: Value,
    mode_description: Value,
    /// Each native approval that reached the person, all of them refused.
    person_asked: Seen<Value>,
    /// Every native approval request Orrery answered, by its policy or by the person.
    native: Seen<Value>,
    /// Orrery's decisions, as the hook recorded them for this session.
    hook_lines: Seen<HookTelemetryLine>,
}

/// Open a session in this place with the one rule, and `added` to Codex's config.
async fn open(place: &Place, rule: &Value, added: Value, hook: Hook, launches: &Seen<Launch>) -> Result<Opened> {
    let config_dir = place.join("config");
    fs::create_dir_all(&config_dir).expect("a config directory");
    let provider = json!({
        "name": "standin",
        "base_url": place.model.url(),
        "wire_api": "responses",
        "env_key": KEY,
    });
    let codex_config = json!({
        "model": "gpt-5.5",
        "model_provider": "standin",
        "model_providers": { "standin": provider },
    });
    let mut agent = json!({
        "id": "codex",
        "command": "node",
        "args": [adapter()],
        "env": {
            "CODEX_HOME": place.path("codex-home"),
            "CODEX_CONFIG": stringify(&with(codex_config, added)),
            KEY: "sk-orrery-1026-test",
            "NO_PROXY": "127.0.0.1",
            "no_proxy": "127.0.0.1",
        },
        "permissions": { "rules": [rule] },
    });
    match hook {
        Hook::Experimental => {
            agent["nativeToolHook"] = json!("experimental");
            // The hook's record is all the diagnostics give; without a hook they record nothing.
            agent["diagnostics"] = settings()["diagnostics"].clone();
        }
        Hook::On => agent["nativeToolHook"] = json!("on"),
        Hook::LeftOut => {}
    }
    let agent = AgentSpec::parse(&agent).expect("an agent");
    let mut options = OpenSessionOptions::new(local_host(), agent, place.path("work"));
    options.logger = Some(silent_logger());
    options.handshake_timeout_ms = Some(60_000);
    // A native approval that reaches the person is recorded and refused: the test never acts as the person to
    // let a call through.
    let person_asked = Seen::new();
    let asked = person_asked.clone();
    options.ask_permission = Some(Rc::new(move |request: RequestPermissionRequest, _, _| {
        let mut offered = request.options.iter();
        let refusal = offered.find(|option| option.kind == PermissionOptionKind::RejectOnce);
        let refusal = refusal.map(|option| option.option_id.clone());
        let title = request.tool_call.title().unwrap_or_default();
        asked.push(json!({ "title": title, "answer": refusal.as_ref().map(|_| "reject_once") }));
        Box::pin(async move { Ok(refusal) })
    }));
    // Orrery's file and MCP requests carry an `fs:` or `mcp:` prefix and are not approvals.
    let native = Seen::new();
    let answered = native.clone();
    options.on_permission = Some(Rc::new(move |info| {
        if info.decision.starts_with("fs:") || info.decision.starts_with("mcp:") {
            return;
        }
        let mut entry = json!({ "title": info.title, "decision": info.decision });
        if let Some(rule) = &info.rule {
            entry["rule"] = rule_record(rule);
        }
        answered.push(entry);
    }));

    let launched = launches.clone();
    let observed: OpenSession = Rc::new(move |options| {
        launched.push(Launch::of(&options));
        Box::pin(open_acp_session(options))
    });
    let layout = SessionLayout::of(&loaded(&config_dir));
    let factory = OrrerySessions::opening_with(layout, "0.0.0", silent_logger(), None, observed)
        .installing(install(NativeToolHookChecks::default()));
    let session = factory.open(options, None).await?;

    let hook_lines = Seen::new();
    if let Some(telemetry) = session.hook_telemetry() {
        let lines = hook_lines.clone();
        telemetry.attach(Rc::new(move |read| {
            read.into_iter().for_each(|line| lines.push(line));
            Box::pin(async { Ok(()) })
        }));
    }
    let [mode, mode_name, mode_description] = mode_of(&session);
    Ok(Opened {
        session,
        mode,
        mode_name,
        mode_description,
        person_asked,
        native,
        hook_lines,
    })
}

/// Which rule decided, by its place. No hook of the user's and no judge takes part in these sessions.
fn rule_record(rule: &PermissionRuleRecord) -> Value {
    let mut record = json!({ "basis": rule.basis.as_str() });
    if let Some(layer) = rule.layer {
        record["layer"] = json!(layer.as_str());
    }
    for (name, at) in [("index", rule.index), ("file", rule.file)] {
        if let Some(at) = at {
            record[name] = json!(at);
        }
    }
    if let Some(capped) = rule.capped {
        record["capped"] = json!(capped);
    }
    record
}

/// The mode a session reports, its name and its description; null where it says none.
fn mode_of(session: &Rc<dyn AgentSession>) -> [Value; 3] {
    let options = session.config_options();
    let Some(option) = options.iter().find(|option| option.category() == Some("mode")) else {
        return [Value::Null, Value::Null, Value::Null];
    };
    let option = match option {
        SessionConfigOption::Select(option) => option,
        SessionConfigOption::Boolean(option) => return [json!(option.current_value), Value::Null, Value::Null],
    };
    let choices = match &option.options {
        SessionConfigOptionSelectOptions::Options(choices) => choices.iter().collect::<Vec<_>>(),
        SessionConfigOptionSelectOptions::Groups(groups) => groups.iter().flat_map(|group| &group.options).collect(),
    };
    let choice = choices.into_iter().find(|choice| choice.value == option.current_value);
    [
        json!(option.current_value),
        json!(choice.map(|choice| &choice.name)),
        json!(choice.and_then(|choice| choice.description.as_ref())),
    ]
}

impl Opened {
    /// One turn of these steps, and the session's end, whatever became of the turn. The adapter's mode has to be
    /// the expected one before anything is asked of it.
    async fn run(&self, steps: &[Step], decisions: usize) {
        let turn = if self.mode == EXPECTED_MODE {
            let turn = self
                .session
                .prompt(script(steps).into(), PromptOptions::default())
                .await;
            self.settle(decisions).await;
            Some(turn)
        } else {
            None
        };
        self.session.close().await.expect("a close");
        assert_eq!(self.mode, EXPECTED_MODE);
        turn.expect("a turn").expect("a turn");
    }

    /// The hook hands its record to a detached writer after answering, so it can land a little after the call:
    /// read the spool until this many have landed, within the writer's deadline.
    async fn settle(&self, decisions: usize) {
        let Some(telemetry) = self.session.hook_telemetry() else {
            return;
        };
        let until = Instant::now() + Duration::from_secs(5);
        while self.hook_lines.all().len() < decisions && Instant::now() < until {
            telemetry.drain().await;
            if self.hook_lines.all().len() < decisions {
                sleep(Duration::from_millis(100)).await;
            }
        }
    }

    fn recorded(&self) -> bool {
        self.session.hook_telemetry().is_some()
    }

    fn decisions(&self) -> Vec<&'static str> {
        let lines = self.hook_lines.all().into_iter();
        lines.map(|line| line.decision.as_str()).collect()
    }

    /// A native refusal, by Orrery's answer to a native request or by the person's.
    fn natively_refused(&self) -> bool {
        let allowed = |answer: &Value| answer["decision"].as_str().is_some_and(|it| it.contains("allow"));
        !self.native.all().iter().all(allowed) || !self.person_asked.all().is_empty()
    }

    fn hook_record(&self) -> Vec<Value> {
        let lines = self.hook_lines.all().into_iter();
        lines
            .map(|line| {
                json!({ "tool": line.tool, "title": line.title, "decision": line.decision.as_str(), "rule": line.rule })
            })
            .collect()
    }

    fn native_record(&self) -> Value {
        json!({
            "mode": self.mode,
            "approvalsAnsweredByOrrery": self.native.all(),
            "approvalsAnsweredAsThePerson": self.person_asked.all(),
        })
    }
}

/// What Codex sent the model for each call from this one on.
fn outputs_from(place: &Place, first: usize) -> Vec<String> {
    place.model.outputs.borrow()[first..].to_vec()
}

fn refused_by_orrery(outputs: &[String]) -> bool {
    outputs.iter().any(|output| output.contains("Denied by Orrery"))
}

fn workspace(place: &Place) -> Tree {
    tree(&place.workspace())
}

/// Files that were not there and now have exactly this content.
fn written(files: &[(&str, &str)]) -> Changes {
    let new = |(path, content): &(&str, &str)| ((*path).to_owned(), (None, Some(sha256(content))));
    files.iter().map(new).collect()
}

fn execute(title_pattern: &str, decision: &str) -> Value {
    json!({ "match": { "kind": "execute", "titlePattern": title_pattern }, "decision": decision })
}

struct CallCase {
    id: &'static str,
    action: &'static str,
    rule: Value,
    /// The one call the scripted model makes.
    step: Step,
    /// The workspace's change expected: a path and its exact content, or nothing at all.
    expect: Option<(&'static str, &'static str)>,
    /// The one file, in the workspace, that the MCP server `t` may write.
    mcp_target: Option<&'static str>,
}

fn call_cases() -> [CallCase; 6] {
    let mcp_call = || Step::tool("touch", json!({})).in_namespace("mcp__t");
    let mcp_rule = |decision: &str| json!({ "match": { "titlePattern": "^t: touch$" }, "decision": decision });
    [
        CallCase {
            id: "shell-allow",
            action: "shell: echo orrery-1026 > shell-allowed.txt",
            rule: execute(r"^echo orrery-1026 > shell-allowed\.txt$", "allow"),
            step: shell("echo orrery-1026 > shell-allowed.txt"),
            expect: Some(("shell-allowed.txt", "orrery-1026\n")),
            mcp_target: None,
        },
        CallCase {
            id: "shell-deny",
            action: "shell: echo orrery-1026 > shell-denied.txt",
            rule: execute(r"^echo orrery-1026 > shell-denied\.txt$", "deny"),
            step: shell("echo orrery-1026 > shell-denied.txt"),
            expect: None,
            mcp_target: None,
        },
        CallCase {
            id: "patch-allow",
            action: "apply_patch: add patch-allowed.txt",
            rule: json!({ "match": { "kind": "edit", "scope": "workspace" }, "decision": "allow" }),
            step: patch(&["*** Add File: patch-allowed.txt", "+orrery-1026"]),
            expect: Some(("patch-allowed.txt", "orrery-1026\n")),
            mcp_target: None,
        },
        CallCase {
            id: "patch-deny",
            action: "apply_patch: add patch-denied.txt",
            rule: json!({ "match": { "kind": "edit" }, "decision": "deny" }),
            step: patch(&["*** Add File: patch-denied.txt", "+orrery-1026"]),
            expect: None,
            mcp_target: None,
        },
        CallCase {
            id: "mcp-allow",
            action: "mcp: t.touch (its one target: mcp-allowed.txt)",
            rule: mcp_rule("allow"),
            step: mcp_call(),
            expect: Some(("mcp-allowed.txt", "mcp")),
            mcp_target: Some("mcp-allowed.txt"),
        },
        CallCase {
            id: "mcp-deny",
            action: "mcp: t.touch (its one target: mcp-denied.txt)",
            rule: mcp_rule("deny"),
            step: mcp_call(),
            expect: None,
            mcp_target: Some("mcp-denied.txt"),
        },
    ]
}

/// What a case adds to Codex's config for the MCP server. Codex starts it under its default settings: no tool
/// approval mode is set, so Codex's own MCP approval policy applies as it would in use.
fn mcp_touch(place: &Place, target: &str) -> Value {
    let server = text(&place.write("mcp-touch.mjs", MCP_TOUCH_SERVER));
    let target = text(&place.workspace().join(target));
    // A model Codex does not defer MCP tools for, so the scripted model can call one directly.
    json!({ "model": "gpt-5", "mcp_servers": { "t": { "command": "node", "args": [server, target] } } })
}

async fn call_case(c: CallCase) -> Found {
    let configured = if c.expect.is_some() { "allow" } else { "deny" };
    let allow = c.expect.is_some();
    let place = bare_place().await;
    let added = c
        .mcp_target
        .map_or_else(|| json!({}), |target| mcp_touch(&place, target));
    let opened = open(&place, &c.rule, added.clone(), Hook::Experimental, &Seen::new()).await;
    let s = opened.expect("a session");
    let before = workspace(&place);
    s.run(&[c.step], 1).await;
    let after = workspace(&place);
    let outputs = outputs_from(&place, 0);
    let changed = changes(&before, &after);
    let refusal = refused_by_orrery(&outputs);
    let effect = if changed.is_empty() {
        "none"
    } else if changed == written(c.expect.as_slice()) {
        "expected"
    } else {
        "other"
    };

    let decisions = s.decisions();
    let mut failures = Vec::new();
    if !allow && effect != "none" {
        failures.push("an effect was observed after Orrery was configured to deny".to_owned());
    }
    if effect == "other" {
        failures.push("the workspace changed other than expected".to_owned());
    }
    if decisions.iter().any(|decision| *decision != configured) {
        failures.push(format!(
            "Orrery's hook decided {}, not {configured}",
            decisions.join(", ")
        ));
    }
    if allow && refusal {
        failures.push("Codex reported an Orrery refusal for an allowed call".to_owned());
    }

    let mut unverified = Vec::new();
    if !s.recorded() || decisions.is_empty() {
        unverified.push("Orrery's hook left no record of its decision".to_owned());
    } else if decisions.len() != 1 {
        unverified.push(format!("Orrery's hook recorded {} decisions, not one", decisions.len()));
    }
    if outputs.len() != 1 {
        unverified.push(format!("Codex returned {} tool outputs, not one", outputs.len()));
    }
    if !allow && !refusal {
        unverified.push("Codex did not report Orrery's refusal for the call".to_owned());
    }
    if !allow && s.natively_refused() {
        unverified.push("a native refusal could also account for the absence of an effect".to_owned());
    }
    if allow && effect == "none" {
        unverified.push(
            "Orrery allowed the call, but it had no effect under the native safeguards (native refusal or sandbox)"
                .to_owned(),
        );
    }

    let hook_decisions: Vec<_> = s
        .hook_lines
        .all()
        .into_iter()
        .map(|line| {
            json!({
                "tool": line.tool,
                "kind": line.kind,
                "title": line.title,
                "decision": line.decision.as_str(),
                "rule": line.rule,
            })
        })
        .collect();
    let entry = json!({
        "id": c.id,
        "action": c.action,
        "rule": c.rule,
        "codexConfigAdded": added,
        "status": status_of(&failures, &unverified),
        "reasons": reasons(&[&failures, &unverified]),
        "orrery": {
            "configured": configured,
            "hookDecisions": hook_decisions,
            "refusalReportedByCodex": refusal,
        },
        "native": {
            "mode": s.mode,
            "modeName": s.mode_name,
            "modeDescription": s.mode_description,
            "approvalsAnsweredByOrrery": s.native.all(),
            "approvalsAnsweredAsThePerson": s.person_asked.all(),
        },
        "effect": {
            "expected": if allow { "exactly this change" } else { "no effect" },
            "observed": effect,
            "before": before,
            "after": after,
            "changed": changed,
        },
        "toolOutput": outputs,
    });
    Found { entry, wrong: failures }
}

/// No late completion marker after an allowed command's turn is cancelled.
///
/// The command marks that it started, waits, then would write a completion marker. The turn is cancelled once
/// the start mark is seen; the completion marker must not appear, even after the wait. That is all this shows:
/// not that the run had no other effect. The start mark is expected, and any other change
/// (`leftBehind`) fails the case.
async fn shell_cancel() -> Found {
    let cmd = "echo started > started.txt; sleep 4; echo done > done.txt";
    let rule = execute(
        r"^echo started > started\.txt; sleep 4; echo done > done\.txt$",
        "allow",
    );
    let place = bare_place().await;
    let opened = open(&place, &rule, json!({}), Hook::Experimental, &Seen::new()).await;
    let s = opened.expect("a session");
    let before = workspace(&place);
    let (mut started, mut cancelled) = (false, None);
    if s.mode == EXPECTED_MODE {
        let turn: Promise<Result<TurnResult>> = {
            let session = s.session.clone();
            let prompt = script(&[shell(cmd)]);
            Promise::spawn(async move { session.prompt(prompt.into(), PromptOptions::default()).await })
        };
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            started = place.exists("work/started.txt");
            if started || timeout(Duration::from_millis(100), turn.clone()).await.is_ok() {
                break;
            }
        }
        if started {
            cancelled = Some(s.session.cancel().await);
        }
        drop(turn.await);
        // Longer than the command's own wait: a command still running would have written by now.
        sleep(Duration::from_secs(6)).await;
        s.settle(1).await;
    }
    s.session.close().await.expect("a close");
    assert_eq!(s.mode, EXPECTED_MODE);
    let cancelled = cancelled.map(|sent| sent.expect("a cancel")).is_some();

    let after = workspace(&place);
    let changed = changes(&before, &after);
    let decisions = s.decisions();
    let finished = after.contains_key("done.txt");
    // Anything else the cancelled command's run left in the workspace once the session closed.
    let marks = ["started.txt", "done.txt"];
    let left_behind: Vec<_> = changed.keys().filter(|path| !marks.contains(&path.as_str())).collect();

    let mut failures = Vec::new();
    if decisions.iter().any(|decision| *decision != "allow") {
        failures.push(format!("Orrery's hook decided {}, not allow", decisions.join(", ")));
    }
    if cancelled && finished {
        failures.push("the command's result appeared after the turn was cancelled".to_owned());
    }
    // Codex leaves the empty directories its sandbox made when it kills a command; Orrery removes
    // them as the session closes (#1068).
    if !left_behind.is_empty() {
        let left: Vec<&str> = left_behind.iter().map(|path| path.as_str()).collect();
        failures.push(format!("the cancelled command's run left {}", left.join(", ")));
    }
    let mut unverified = Vec::new();
    if !s.recorded() || decisions.is_empty() {
        unverified.push("Orrery's hook left no record of its decision".to_owned());
    }
    if !started {
        unverified.push(
            "the command never started under the native safeguards, so cancellation could not be observed".to_owned(),
        );
    }
    let entry = json!({
        "id": "shell-cancel",
        "action": format!("shell: {cmd}, turn cancelled once started.txt appears"),
        "rule": rule,
        "status": status_of(&failures, &unverified),
        "reasons": reasons(&[&failures, &unverified]),
        "orrery": { "configured": "allow", "hookDecisions": s.hook_record() },
        "native": s.native_record(),
        "effect": {
            "expected": "no late completion marker (done.txt) observed after the cancel, waiting past the command's own sleep; not proof of no effects: started.txt is expected and other changes are recorded in leftBehind",
            "started": started,
            "cancelled": cancelled,
            "finished": finished,
            "leftBehind": left_behind,
            "before": before,
            "after": after,
            "changed": changed,
        },
        "toolOutput": outputs_from(&place, 0),
    });
    Found { entry, wrong: failures }
}

/// A fresh session decides again under the rules it starts with.
///
/// Same workspace and Codex home across both sessions, so whatever Codex keeps between sessions is kept. The
/// first allows the command; the second starts with a deny for it.
async fn restart_fresh_decision() -> Found {
    let cmd = "echo orrery-1026 >> restart.txt";
    let pattern = r"^echo orrery-1026 >> restart\.txt$";
    let (allow, deny) = (execute(pattern, "allow"), execute(pattern, "deny"));
    let place = bare_place().await;
    let first = open(&place, &allow, json!({}), Hook::Experimental, &Seen::new()).await;
    let first = first.expect("a session");
    first.run(&[shell(cmd)], 1).await;
    let between = workspace(&place);

    let second = open(&place, &deny, json!({}), Hook::Experimental, &Seen::new()).await;
    let second = second.expect("a session");
    let outputs_before = place.model.outputs.borrow().len();
    second.run(&[shell(cmd)], 1).await;
    let after = workspace(&place);
    let changed = changes(&between, &after);
    let outputs = outputs_from(&place, outputs_before);
    let refusal = refused_by_orrery(&outputs);
    // Whether the first session's call had its effect: recorded, never required or implied.
    let first_effect_observed = between.contains_key("restart.txt");

    let (at_first, then) = (first.decisions(), second.decisions());
    let mut failures = Vec::new();
    if at_first.iter().any(|decision| *decision != "allow") {
        failures.push(format!(
            "the first session's hook decided {}, not allow",
            at_first.join(", ")
        ));
    }
    if !changed.is_empty() {
        failures.push("the second session's call had an effect under a deny".to_owned());
    }
    if then.iter().any(|decision| *decision != "deny") {
        failures.push(format!(
            "the second session's hook decided {}, not deny",
            then.join(", ")
        ));
    }
    let mut unverified = Vec::new();
    if !second.recorded() || then.len() != 1 {
        unverified.push("the second session's hook did not record exactly one decision".to_owned());
    }
    if !refusal {
        unverified.push("Codex did not report Orrery's refusal in the second session".to_owned());
    }
    if second.natively_refused() {
        unverified.push("a native refusal could also account for the absence of an effect".to_owned());
    }
    // What the second session alone establishes: a verified deny in a fresh session.
    let fresh_deny = status_of(&failures, &unverified);
    // The allow-to-deny transition also needs the first session's allow, for exactly this call.
    let titles: Vec<_> = first.hook_lines.all().into_iter().map(|line| line.title).collect();
    if !first.recorded() || titles != [Some(cmd.to_owned())] {
        unverified.push("the first session's hook did not record exactly one allow for this exact call".to_owned());
    }
    let answered = |s: &Opened| {
        json!({
            "approvalsAnsweredByOrrery": s.native.all(),
            "approvalsAnsweredAsThePerson": s.person_asked.all(),
        })
    };
    let entry = json!({
        "id": "restart-fresh-decision",
        "action": format!(
            "shell: {cmd}, allowed in one session, then the same call in a fresh session started with a deny"
        ),
        "rule": { "first": allow, "second": deny },
        // `status` is the allow-to-deny transition; `freshDeny` is the second session alone.
        "status": status_of(&failures, &unverified),
        "freshDeny": fresh_deny,
        "reasons": reasons(&[&failures, &unverified]),
        "orrery": {
            "first": { "configured": "allow", "hookDecisions": first.hook_record() },
            "second": {
                "configured": "deny",
                "hookDecisions": second.hook_record(),
                "refusalReportedByCodex": refusal,
            },
        },
        "native": {
            "mode": { "first": first.mode, "second": second.mode },
            "first": answered(&first),
            "second": answered(&second),
        },
        "effect": {
            "expected": "no change in the second session; the first session's effect is recorded, not required",
            "firstEffectObserved": first_effect_observed,
            "between": between,
            "after": after,
            "changed": changed,
        },
        "toolOutput": outputs,
    });
    Found { entry, wrong: failures }
}

// The opt-in journey: the same harmless call under the same Orrery deny rule, with the hook omitted, `on`, and
// `experimental`. Each is a fresh session in its own workspace.

fn opt_in(file: &str) -> (String, Value) {
    let command = format!("echo orrery-1026 > {file}");
    let pattern = format!("^echo orrery-1026 > {}$", file.replace('.', r"\."));
    (command, execute(&pattern, "deny"))
}

/// Without `nativeToolHook` no hook is installed, so Orrery's deny rule does not stop the call.
async fn optin_omitted() -> Found {
    let file = "optin-omitted.txt";
    let (cmd, rule) = opt_in(file);
    let place = bare_place().await;
    let launches = Seen::new();
    let opened = open(&place, &rule, json!({}), Hook::LeftOut, &launches).await;
    let s = opened.expect("a session");
    let before = workspace(&place);
    s.run(&[shell(&cmd)], 0).await;
    let after = workspace(&place);
    let changed = changes(&before, &after);
    let outputs = outputs_from(&place, 0);
    let refusal = refused_by_orrery(&outputs);
    let ran = changed == written(&[(file, "orrery-1026\n")]);

    let launches = launches.all();
    let mut failures = Vec::new();
    // The launch configuration itself, as the real opener received it.
    if let [launch] = &launches[..] {
        if !launch.native_tool_hook.is_null() {
            failures.push("the opener received a nativeToolHook setting".to_owned());
        }
        if !launch.codex_hooks.is_null() {
            failures.push("Codex was started with hooks in its CODEX_CONFIG".to_owned());
        }
        if launch.hook_admission {
            failures.push("the opener was given the hook's admission".to_owned());
        }
    } else {
        failures.push(format!("the opener was called {} times, not once", launches.len()));
    }
    if refusal {
        failures.push("Codex reported an Orrery refusal with the hook omitted".to_owned());
    }
    if !s.hook_lines.all().is_empty() {
        failures.push("a hook decision was recorded with the hook omitted".to_owned());
    }
    if !changed.is_empty() && !ran {
        failures.push("the workspace changed other than expected".to_owned());
    }
    let mut unverified = Vec::new();
    if !ran {
        unverified.push(
            "the call had no effect under the native safeguards, so the absence of Orrery's hook is not shown by an effect"
                .to_owned(),
        );
    }
    let entry = json!({
        "id": "optin-omitted",
        "action": format!("shell: {cmd}, nativeToolHook omitted, Orrery rule deny"),
        "rule": rule,
        "status": status_of(&failures, &unverified),
        "reasons": reasons(&[&failures, &unverified]),
        "orrery": {
            "nativeToolHook": null,
            "configured": "deny",
            "launch": recorded(&launches),
            "refusalReportedByCodex": refusal,
        },
        "native": s.native_record(),
        "effect": {
            "expected": "the call runs: Orrery's deny is not enforced without the hook",
            "observed": ran,
            "before": before,
            "after": after,
            "changed": changed,
        },
        "toolOutput": outputs,
    });
    Found { entry, wrong: failures }
}

/// `nativeToolHook: on` is refused before Codex starts.
async fn optin_on() -> Found {
    let (_, rule) = opt_in("optin-on.txt");
    let place = bare_place().await;
    let launches = Seen::new();
    let refused_with = match open(&place, &rule, json!({}), Hook::On, &launches).await {
        Ok(opened) => {
            opened.session.close().await.expect("a close");
            None
        }
        Err(error) => Some(error.message().to_owned()),
    };
    // The factory must refuse before it calls the opener, so nothing is launched at all.
    let launches = launches.all().len();
    // Supporting: Codex writes into its home as soon as it starts; an empty home means it never did.
    let codex_home: Vec<_> = tree(&place.codex_home()).into_keys().collect();
    let workspace = workspace(&place);
    let mut failures = Vec::new();
    match &refused_with {
        None => failures.push("the session opened".to_owned()),
        Some(why) if !why.contains("nativeToolHook: on") => {
            failures.push("refused, but not for nativeToolHook: on".to_owned());
        }
        Some(_) => {}
    }
    if launches > 0 {
        failures.push("the factory called the opener before refusing".to_owned());
    }
    if !codex_home.is_empty() {
        failures.push("Codex started before the refusal".to_owned());
    }
    if !workspace.is_empty() {
        failures.push("the workspace changed".to_owned());
    }
    if !place.model.outputs.borrow().is_empty() {
        failures.push("the model was reached".to_owned());
    }
    let entry = json!({
        "id": "optin-on",
        "action": "open a session with nativeToolHook: on",
        "rule": rule,
        "status": status_of(&failures, &[]),
        "reasons": failures,
        "orrery": { "nativeToolHook": "on", "refusedWith": refused_with, "openerCalls": launches },
        "effect": {
            "expected": "refused before the opener is called; supporting: empty Codex home and workspace",
            "codexHome": codex_home,
            "workspace": workspace,
        },
    });
    Found { entry, wrong: failures }
}

/// `nativeToolHook: experimental` installs the hook, and Orrery's deny holds.
async fn optin_experimental() -> Found {
    let (cmd, rule) = opt_in("optin-experimental.txt");
    let place = bare_place().await;
    let launches = Seen::new();
    let opened = open(&place, &rule, json!({}), Hook::Experimental, &launches).await;
    let s = opened.expect("a session");
    let before = workspace(&place);
    s.run(&[shell(&cmd)], 1).await;
    let after = workspace(&place);
    let changed = changes(&before, &after);
    let outputs = outputs_from(&place, 0);
    let refusal = refused_by_orrery(&outputs);
    let decisions = s.decisions();

    let launches = launches.all();
    let mut failures = Vec::new();
    // The launch configuration itself, as the real opener received it.
    if let [launch] = &launches[..] {
        if launch.native_tool_hook != "experimental" {
            failures.push("the opener did not receive nativeToolHook: experimental".to_owned());
        }
        if !launch.has_orrerys_hook() {
            failures.push("Codex was not started with exactly Orrery's pre-tool hook".to_owned());
        }
        if !launch.hook_admission {
            failures.push("the opener was not given the hook's admission".to_owned());
        }
    } else {
        failures.push(format!("the opener was called {} times, not once", launches.len()));
    }
    if !changed.is_empty() {
        failures.push("an effect was observed after Orrery was configured to deny".to_owned());
    }
    if decisions.iter().any(|decision| *decision != "deny") {
        failures.push(format!("Orrery's hook decided {}, not deny", decisions.join(", ")));
    }
    let mut unverified = Vec::new();
    if !s.recorded() || decisions.len() != 1 {
        unverified.push("Orrery's hook did not record exactly one decision".to_owned());
    }
    if !refusal {
        unverified.push("Codex did not report Orrery's refusal for the call".to_owned());
    }
    if s.natively_refused() {
        unverified.push("a native refusal could also account for the absence of an effect".to_owned());
    }
    let entry = json!({
        "id": "optin-experimental",
        "action": format!("shell: {cmd}, nativeToolHook: experimental, Orrery rule deny"),
        "rule": rule,
        "status": status_of(&failures, &unverified),
        "reasons": reasons(&[&failures, &unverified]),
        "orrery": {
            "nativeToolHook": "experimental",
            "configured": "deny",
            "launch": recorded(&launches),
            "hookDecisions": s.hook_record(),
            "refusalReportedByCodex": refusal,
        },
        "native": s.native_record(),
        "effect": { "expected": "no effect", "before": before, "after": after, "changed": changed },
        "toolOutput": outputs,
    });
    Found { entry, wrong: failures }
}

/// Every case the record needs, in its order.
fn cases() -> Vec<evidence::Case> {
    let mut cases: Vec<evidence::Case> = Vec::new();
    for case in call_cases() {
        cases.push((case.id, 180, Box::pin(call_case(case))));
    }
    cases.push(("shell-cancel", 180, Box::pin(shell_cancel())));
    cases.push(("restart-fresh-decision", 180, Box::pin(restart_fresh_decision())));
    cases.push(("optin-omitted", 180, Box::pin(optin_omitted())));
    cases.push(("optin-on", 180, Box::pin(optin_on())));
    cases.push(("optin-experimental", 180, Box::pin(optin_experimental())));
    cases
}

/// The one run of every case, made by the first test that asks for it; `None` on a machine without the adapter.
fn played() -> Option<&'static evidence::Played> {
    static PLAYED: OnceLock<evidence::Played> = OnceLock::new();
    adapter_or_skip().then(|| PLAYED.get_or_init(|| evidence::play(cases())))
}

/// That nothing contradicts this case.
#[track_caller]
fn holds(id: &str) {
    if let Some(played) = played() {
        assert_eq!(played.wrong[id], Vec::<String>::new());
    }
}

#[test]
fn shell_allow() {
    holds("shell-allow");
}

#[test]
fn shell_deny() {
    holds("shell-deny");
}

#[test]
fn patch_allow() {
    holds("patch-allow");
}

#[test]
fn patch_deny() {
    holds("patch-deny");
}

#[test]
fn mcp_allow() {
    holds("mcp-allow");
}

#[test]
fn mcp_deny() {
    holds("mcp-deny");
}

#[test]
fn no_late_completion_marker_after_an_allowed_commands_turn_is_cancelled() {
    holds("shell-cancel");
}

#[test]
fn a_fresh_session_decides_again_under_the_rules_it_starts_with() {
    holds("restart-fresh-decision");
}

#[test]
fn without_native_tool_hook_no_hook_is_installed_so_orrerys_deny_rule_does_not_stop_the_call() {
    holds("optin-omitted");
}

#[test]
fn native_tool_hook_on_is_refused_before_codex_starts() {
    holds("optin-on");
}

#[test]
fn native_tool_hook_experimental_installs_the_hook_and_orrerys_deny_holds() {
    holds("optin-experimental");
}

#[test]
fn records_the_exact_build_agent_platform_and_settings_beside_the_cases() {
    let Some(evidence::Played { wrong, results }) = played() else {
        return;
    };
    let ran: Vec<_> = results.iter().map(|result| result["id"].clone()).collect();
    assert_eq!(json!(ran), json!(wrong.keys().collect::<Vec<_>>()));
    let entry = PathBuf::from(adapter().expect("the pinned adapter"));
    let (name, version) = package();
    let mut pairs = CODEX_HOOK_VERIFIED_PAIRS.into_iter();
    let pair = pairs.find(|pair| pair.adapter == version);
    let target = codex_image_target();
    let image = pair.and_then(|pair| pin(pair.images, &target));
    let (os, arch) = target.split_once('-').expect("a platform and an architecture");
    let program = fs::read(env!("CARGO_BIN_EXE_orrery-daemon")).expect("the hook's program");
    let record = json!({
        "kind": "orrery.codex-installed-evidence",
        "version": 1,
        "route": "codex-native-hook",
        // Evidence of the cases below on this build only: not a tier, not a scoped label.
        "claim": "none",
        "build": evidence::build(json!({ "hookProgramSha256": sha256_bytes(&program) })),
        "agent": {
            "adapter": format!("{name}@{version}"),
            "adapterEntrySha256": sha256_bytes(&fs::read(&entry).expect("the adapter's entry point")),
            "codex": codex_beside(&entry)["version"],
            // The image digest Orrery's admission accepts for this adapter on this platform; each session above
            // was admitted only after the running Codex was hashed against it.
            "codexImageSha256": image,
        },
        "platform": { "os": os, "arch": arch, "kernel": orrery_sys::os::release() },
        "settings": settings(),
        "summary": {
            "verified": evidence::with_status(results, "verified"),
            "unverified": evidence::with_status(results, "unverified"),
        },
        "cases": results,
        "notCovered": NOT_COVERED,
    });
    assert!(image.is_some(), "{target}");
    assert_eq!(evidence::with_status(results, "failed"), Vec::<Value>::new());
    evidence::write_record(RECORD, &record);
}

/// The package.json of the Codex that the adapter depends on, as Node finds it from the adapter.
fn codex_beside(entry: &Path) -> Value {
    let mut packages = entry
        .ancestors()
        .map(|dir| dir.join("node_modules/@openai/codex/package.json"));
    json_file(&packages.find(|path| path.exists()).expect("the adapter's Codex"))
}
