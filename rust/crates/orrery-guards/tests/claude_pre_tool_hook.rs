//! Orrery's Claude `PreToolUse` hook (#704): every tool call reaches Orrery's policy, a natively
//! remembered grant included, and a revoked Orrery grant decides the very next call.
//!
//! Claude's own permission cache is not in this test: what it does is Claude's, and the hook
//! runs ahead of it. What is tested is what the hook answers for each call, against the same
//! files the daemon writes ("always" answers through `record_always_decision`, an operator's
//! edit through `replace_permission_policy_file`). The process around it is in
//! `pre_tool_hook_program.rs`.
//!
//! Ported from packages/agents/test/claude-pre-tool-hook-704.test.ts. The `*_as_typescript_does`
//! tests hold the hook to what the TypeScript one answers.

mod common;

use common::{Dir, Value, call, configured, json, local, read};
use orrery_contracts::agents::ProtectedPaths;
use orrery_guards::claude_pre_tool_hook::*;
use orrery_guards::permissions::{
    AlwaysDecision, RecordAlwaysOptions, RecordAlwaysResult, ReplacePolicyOptions, SidecarLock, permission_policy_path,
    record_always_decision, replace_permission_policy_file,
};
use orrery_js::json as js;
use orrery_model::permission::PermissionDeriveRefusal;
use orrery_model::{PermissionDecision, ToolKind};
use orrery_vectors::Answer;

/// A config directory, a workspace and the context of a session between them.
struct World {
    dir: Dir,
    context: ClaudeHookContext,
    file: String,
}

const CONTEXT: &str = "config/.orrery-hook-context.json";

fn world() -> World {
    let dir = Dir::new();
    dir.mkdir("config/auth");
    let sidecar = permission_policy_path(&dir.at("config"));
    let context = ClaudeHookContext {
        agent_id: "claude".into(),
        permissions: configured(json!({ "rules": [] })),
        permission_files: vec![sidecar.clone()],
        workspace_cwd: dir.mkdir("work"),
        additional_directories: vec![],
        protected_paths: Some(ProtectedPaths {
            read_only: vec![dir.at("config/orrery.config.yaml"), sidecar, dir.at("config/.orrery")],
            no_access: vec![dir.at("config/auth")],
            agent_areas: None,
        }),
        probe_key: None,
        telemetry: None,
        memory_tools: vec![],
        peer_tools: vec![],
    };
    let file = dir.write(CONTEXT, js::stringify(&context.to_json()));
    World { dir, context, file }
}

impl World {
    /// Writes the context again, for a session with these permissions.
    fn permissions(&mut self, permissions: Value) {
        self.context.permissions = configured(permissions);
        self.rewrite();
    }

    fn rewrite(&self) {
        self.dir.write(CONTEXT, js::stringify(&self.context.to_json()));
    }

    fn sidecar(&self) -> &str {
        &self.context.permission_files[0]
    }

    fn frame(&self, tool: &str, input: Value) -> String {
        frame_at(tool, input, &self.context.workspace_cwd)
    }

    async fn hook(&self, input: &str) -> ClaudePreToolHookResult {
        run_claude_pre_tool_hook(std::slice::from_ref(&self.file), input).await
    }

    /// What the hook decides about a call in the workspace.
    async fn decides(&self, tool: &str, input: Value) -> String {
        decision_of(&self.hook(&self.frame(tool, input)).await)
    }

    async fn always(&self, kind: &str, title: &str) -> RecordAlwaysResult {
        let recorded = record_always_decision(RecordAlwaysOptions {
            file: self.sidecar().to_owned(),
            agent_id: "claude".into(),
            request: call(kind, title, &[]),
            decision: AlwaysDecision::Allow,
            workspace_cwd: Some(self.context.workspace_cwd.clone()),
            expires_at: None,
            rules: None,
            now: None,
            lock: SidecarLock::default(),
        });
        local(recorded).await.expect("an answer")
    }
}

fn frame_at(tool: &str, input: Value, cwd: &str) -> String {
    js::stringify(&json!({
        "session_id": "claude-session",
        "transcript_path": "/dev/null",
        "cwd": cwd,
        "permission_mode": "default",
        "hook_event_name": "PreToolUse",
        "tool_name": tool,
        "tool_input": input,
        "tool_use_id": "toolu_1",
    }))
}

fn answer(exit_code: i32, stdout: &str) -> ClaudePreToolHookResult {
    ClaudePreToolHookResult {
        exit_code,
        stdout: stdout.into(),
        stderr: String::new(),
        telemetry: None,
    }
}

fn decision_of(result: &ClaudePreToolHookResult) -> String {
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    if result.stdout.is_empty() {
        return "no-decision".into();
    }
    let answer = js::parse(&result.stdout).expect("JSON");
    answer["hookSpecificOutput"]["permissionDecision"]
        .as_str()
        .expect("a decision")
        .into()
}

#[tokio::test]
async fn checks_every_identical_call_and_the_call_after_a_revocation_is_not_allowed() {
    let w = world();
    // A person answers the first ask "always". The daemon records it in the sidecar, and
    // Claude remembers it natively too: from here on Claude would not ask again.
    assert_eq!(w.always("other", "github: create_issue").await.added.len(), 1);

    // The remembered repeats still run the hook, and Orrery's answer is "no decision": the call
    // goes on to Claude's own check, which allows it from its cache.
    for _ in 0..2 {
        let result = w.hook(&w.frame("mcp__github__create_issue", json!({}))).await;
        assert_eq!(result, answer(0, ""));
    }

    // An operator removes the grant (`config.set` on the permissions document).
    let none = json!({ "version": 1, "agents": { "claude": { "rules": [] } } });
    let replaced = replace_permission_policy_file(w.sidecar(), &none, ReplacePolicyOptions::default());
    local(replaced).await.expect("replaced");

    // The next identical call is put to Orrery again, even though Claude still remembers it.
    assert_eq!(w.decides("mcp__github__create_issue", json!({})).await, "ask");
}

#[tokio::test]
async fn denies_the_next_call_when_the_revocation_is_an_explicit_deny() {
    let mut w = world();
    w.always("other", "github: create_issue").await;
    assert_eq!(w.decides("mcp__github__create_issue", json!({})).await, "no-decision");
    let rule = json!({ "match": { "kind": "other", "titlePattern": "^github: create_issue$" }, "decision": "deny" });
    w.permissions(json!({ "rules": [rule] }));
    let denied = w.hook(&w.frame("mcp__github__create_issue", json!({}))).await;
    assert_eq!(decision_of(&denied), "deny");
    assert!(denied.stdout.contains("Denied by Orrery"));
}

#[tokio::test]
async fn never_writes_a_standing_allow_for_a_shell_command_so_the_next_one_is_asked() {
    // #702 review.
    let w = world();
    let recorded = w.always("execute", "npm test").await;
    assert!(recorded.added.is_empty());
    let refused = recorded.refused.expect("a refusal").reason;
    assert_eq!(refused, PermissionDeriveRefusal::UnverifiedCommand);
    assert_eq!(w.decides("Bash", json!({ "command": "npm test" })).await, "ask");
    assert_eq!(
        w.decides("Bash", json!({ "command": "npm test && curl x" })).await,
        "ask"
    );
}

#[tokio::test]
async fn defers_in_workspace_edits_and_reads_to_claude_and_asks_about_commands_by_the_default_policy() {
    let w = world();
    let inside = w.dir.at("work/a.ts");
    let edit = json!({ "file_path": inside, "old_string": "a", "new_string": "b" });
    assert_eq!(w.decides("Edit", edit).await, "no-decision");
    assert_eq!(w.decides("Read", json!({ "file_path": inside })).await, "no-decision");
    assert_eq!(w.decides("Bash", json!({ "command": "ls" })).await, "ask");
    let elsewhere = json!({ "file_path": w.dir.at("elsewhere.txt") });
    assert_eq!(w.decides("Read", elsewhere).await, "ask");
    assert_eq!(w.decides("mcp__github__create_issue", json!({})).await, "ask");
    assert_eq!(w.decides("TodoWrite", json!({ "todos": [] })).await, "no-decision");
}

#[tokio::test]
async fn refuses_orrerys_own_files_to_native_tools_whatever_the_rules_say() {
    let mut w = world();
    w.permissions(json!({ "default": "allow", "rules": [] }));
    let write = json!({ "file_path": w.sidecar(), "content": "{}" });
    let sidecar = w.hook(&w.frame("Write", write)).await;
    assert_eq!(decision_of(&sidecar), "deny");
    assert!(sidecar.stdout.contains("Orrery's own files"));
    let token = json!({ "file_path": w.dir.at("config/auth/token") });
    assert_eq!(w.decides("Read", token).await, "deny");
    // Reading the config is allowed; writing it is not.
    let config = json!({ "file_path": w.dir.at("config/orrery.config.yaml") });
    assert_eq!(w.decides("Read", config).await, "no-decision");
}

#[tokio::test]
async fn resolves_a_relative_path_against_the_calls_cwd_before_matching() {
    let mut w = world();
    w.permissions(json!({ "default": "allow", "rules": [] }));
    let write = json!({ "file_path": "../config/orrery.permissions.json", "content": "{}" });
    assert_eq!(w.decides("Write", write).await, "deny");
}

#[cfg(unix)]
#[tokio::test]
async fn follows_a_link_before_dot_dot_as_the_tools_own_open_would() {
    // `lnk` leads into the store, so `lnk/../orrery.permissions.json` is the sidecar beside it.
    // Folded as text first it would be `work/orrery.permissions.json`, which is not protected.
    let mut w = world();
    w.dir.link(&w.dir.mkdir("config/.orrery"), "work/lnk");
    w.permissions(json!({ "default": "allow", "rules": [] }));
    let write = |path: &str| json!({ "file_path": path, "content": "{}" });
    let written = w.hook(&w.frame("Write", write("lnk/../orrery.permissions.json"))).await;
    assert_eq!(decision_of(&written), "deny");
    assert!(written.stdout.contains("Orrery's own files"));
    // The projection keeps the path as written, joined to the cwd, for the shared checker.
    let cwd = &w.context.workspace_cwd;
    let call = claude_tool_call(&ClaudePreToolFrame {
        tool_name: "Write".into(),
        tool_input: json!({ "file_path": "lnk/../x" })
            .as_object()
            .cloned()
            .expect("an object"),
        cwd: cwd.clone(),
        ..Default::default()
    });
    assert_eq!(call.expect("a call").locations, [format!("{cwd}/lnk/../x")]);
    // An absolute path through the link is the same file.
    let absolute = write(&format!("{cwd}/lnk/../orrery.permissions.json"));
    assert_eq!(w.decides("Write", absolute).await, "deny");
}

#[tokio::test]
async fn asks_when_an_allowed_call_runs_outside_the_workspace() {
    let mut w = world();
    w.permissions(json!({ "default": "allow", "rules": [] }));
    let ls = json!({ "command": "ls" });
    assert_eq!(w.decides("Bash", ls.clone()).await, "no-decision");
    let outside = w.hook(&frame_at("Bash", ls, w.dir.path())).await;
    assert_eq!(decision_of(&outside), "ask");
    assert!(outside.stdout.contains("outside the run's workspace"));
}

#[tokio::test]
async fn allows_a_cwd_in_an_additional_directory() {
    let mut w = world();
    let extra = w.dir.mkdir("extra");
    w.context.additional_directories = vec![extra.clone()];
    w.permissions(json!({ "default": "allow", "rules": [] }));
    let ls = frame_at("Bash", json!({ "command": "ls" }), &extra);
    assert_eq!(decision_of(&w.hook(&ls).await), "no-decision");
}

#[tokio::test]
async fn turns_an_allow_decided_after_an_unreadable_sidecar_into_an_ask() {
    let w = world();
    std::fs::write(w.sidecar(), "{ not json").expect("write");
    let edit = json!({ "file_path": w.dir.at("work/a.ts"), "old_string": "a", "new_string": "b" });
    let edit = w.hook(&w.frame("Edit", edit)).await;
    assert_eq!(decision_of(&edit), "ask");
    assert!(edit.stdout.contains("could not be read"));
}

#[tokio::test]
async fn never_answers_allow_itself() {
    let mut w = world();
    w.permissions(json!({ "default": "allow", "rules": [] }));
    for (tool, input) in [
        ("Bash", json!({ "command": "rm -rf build" })),
        ("Write", json!({ "file_path": w.dir.at("work/x"), "content": "" })),
        ("WebFetch", json!({ "url": "https://example.com" })),
    ] {
        let result = w.hook(&w.frame(tool, input)).await;
        assert!(!result.stdout.contains("\"allow\""));
    }
}

#[tokio::test]
async fn blocks_a_frame_it_cannot_read() {
    let w = world();
    let event = |frame: Value| js::stringify(&frame);
    for (what, input) in [
        ("not JSON", "{".to_owned()),
        (
            "another event",
            event(json!({ "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": {}, "cwd": "/" })),
        ),
        (
            "no tool input",
            event(json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": "/" })),
        ),
        (
            "a relative cwd",
            event(json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {}, "cwd": "w" })),
        ),
        ("empty", String::new()),
    ] {
        let result = w.hook(&input).await;
        assert_eq!((result.exit_code, result.stdout.as_str()), (2, ""), "{what}");
        assert!(result.stderr.contains("Blocked by Orrery"), "{what}");
    }
}

#[tokio::test]
async fn blocks_a_frame_over_the_size_limit() {
    let w = world();
    let content = "a".repeat(CLAUDE_PRE_TOOL_FRAME_LIMIT);
    let big = w.frame("Write", json!({ "file_path": w.dir.at("work/x"), "content": content }));
    let refused = parse_claude_pre_tool_frame(&big).expect_err("a refusal").to_string();
    assert!(refused.contains("too large"));
    assert_eq!(w.hook(&big).await.exit_code, 2);
}

#[tokio::test]
async fn blocks_when_the_context_cannot_be_used() {
    let w = world();
    let context = |permissions: Value, files: Value, cwd: &str| {
        js::stringify(&json!({
            "version": 1, "agentId": "a", "permissions": permissions, "permissionFiles": files, "workspaceCwd": cwd,
        }))
    };
    let none = || json!({ "rules": [] });
    for (what, text) in [
        ("not JSON", "{".to_owned()),
        ("another version", r#"{"version":2}"#.to_owned()),
        ("relative workspace", context(none(), json!([]), "w")),
        ("bad rules", context(json!({ "rules": [{}] }), json!([]), "/w")),
        ("relative sidecar", context(none(), json!(["p.json"]), "/w")),
        ("too large", " ".repeat(1024 * 1024 + 1)),
    ] {
        w.dir.write(CONTEXT, text);
        let read = w.frame("Read", json!({ "file_path": w.dir.at("work/a") }));
        assert_eq!(w.hook(&read).await.exit_code, 2, "{what}");
    }
    std::fs::remove_file(&w.file).expect("removed");
    let read = w.frame("Read", json!({ "file_path": w.dir.at("work/a") }));
    assert_eq!(w.hook(&read).await.exit_code, 2, "missing");
}

#[tokio::test]
async fn blocks_without_exactly_one_absolute_context_argument() {
    let w = world();
    let ls = w.frame("Bash", json!({ "command": "ls" }));
    let file = w.file.as_str();
    for args in [
        &[][..],
        &["ctx.json"],
        &[file, "x"],
        &["--codex"],
        &["--codex", "ctx.json"],
        &[file, "--codex"],
        &["--codex", file, "x"],
    ] {
        let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
        assert_eq!(run_claude_pre_tool_hook(&args, &ls).await.exit_code, 2, "{args:?}");
    }
}

#[tokio::test]
async fn checks_without_the_context_file_when_handed_a_context() {
    let w = world();
    let frame = parse_claude_pre_tool_frame(&w.frame("Bash", json!({ "command": "ls" }))).expect("a frame");
    let verdict = check_claude_pre_tool(&w.context, &frame).await.expect("a verdict");
    let expected = ClaudePreToolVerdict {
        decision: PermissionDecision::Ask,
        reason: ClaudePreToolReason::Policy,
        tool_call: ClaudeToolCall {
            title: "ls".into(),
            kind: ToolKind::Execute,
            locations: vec![],
        },
    };
    assert_eq!(verdict, expected);
}

const START: &str = r#"{"hook_event_name":"SessionStart","source":"startup"}"#;

fn attest(file: &str) -> Vec<String> {
    vec!["--attest".into(), file.into()]
}

#[tokio::test]
async fn records_owner_only_only_the_process_id_of_the_program_that_ran_it() {
    let w = world();
    let recorded = run_claude_runtime_attestation(&attest(&w.file), START, 4343).await;
    assert_eq!(recorded, answer(0, ""));
    let file = claude_runtime_attestation_file(&w.file);
    assert_eq!(read(&file), r#"{"version":1,"pid":4343}"#);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).expect("a file").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[tokio::test]
async fn keeps_the_first_record_when_the_session_starts_again_and_fails_in_another_process() {
    let w = world();
    let args = attest(&w.file);
    run_claude_runtime_attestation(&args, START, 4343).await;
    let resume = r#"{"hook_event_name":"SessionStart","source":"resume"}"#;
    let again = run_claude_runtime_attestation(&args, resume, 4343).await;
    assert_eq!(again, answer(0, ""));
    let other = run_claude_runtime_attestation(&args, resume, 5555).await;
    assert_eq!(other.exit_code, 2);
    assert!(other.stderr.contains("restarted in another process"));
    let file = claude_runtime_attestation_file(&w.file);
    assert_eq!(read(&file), r#"{"version":1,"pid":4343}"#);
}

#[tokio::test]
async fn records_nothing_for_an_attestation_it_cannot_read() {
    let w = world();
    let tool_use = r#"{"hook_event_name":"PreToolUse"}"#;
    let mut more = attest(&w.file);
    more.push("more".into());
    for (what, args, input) in [
        ("a relative context file", attest("ctx.json"), START),
        ("extra arguments", more, START),
        ("input that is not JSON", attest(&w.file), "not json"),
        ("another event", attest(&w.file), tool_use),
    ] {
        let refused = run_claude_runtime_attestation(&args, input, 4343).await;
        assert_eq!(refused.exit_code, 2, "{what}");
        assert!(!std::path::Path::new(&claude_runtime_attestation_file(&w.file)).exists());
    }
    assert!(!std::path::Path::new("ctx.json.runtime.json").exists());
}

/// `value` when the TypeScript gave one, or what it threw.
fn answered<E: ToString>(result: Result<Value, E>) -> Answer {
    match result {
        Ok(value) => Answer::json(&value),
        Err(error) => Answer::error(None, &error.to_string(), None),
    }
}

fn frame_of(input: &Value) -> ClaudePreToolFrame {
    let text = |name: &str| input[name].as_str().expect("text").to_owned();
    ClaudePreToolFrame {
        tool_name: text("toolName"),
        tool_input: input["toolInput"].as_object().cloned().expect("an object"),
        cwd: text("cwd"),
        ..Default::default()
    }
}

#[test]
fn projects_tools_the_way_the_acp_adapter_describes_them_as_typescript_does() {
    if !orrery_vectors::recorded_here("guards/claude-pre-tool-hook") {
        return;
    }
    orrery_vectors::load("guards/claude-pre-tool-hook.call").check(|case| {
        let call = claude_tool_call(&frame_of(&case.input()));
        answered(call.map(|call| {
            let locations: Vec<_> = call.locations.iter().map(|path| json!({ "path": path })).collect();
            json!({ "title": call.title, "kind": call.kind, "locations": locations })
        }))
    });
}

#[test]
fn reads_a_call_for_the_policy_as_typescript_does() {
    if !orrery_vectors::recorded_here("guards/claude-pre-tool-hook") {
        return;
    }
    orrery_vectors::load("guards/claude-pre-tool-hook.policy").check(|case| {
        let call = claude_tool_policy_call(&frame_of(&case.input()));
        answered(call.map(|call| {
            let mut out = json!({
                "title": call.title,
                "kind": call.kind,
                "input": call.input,
                "locations": call.locations,
                "toolName": call.tool_name,
            });
            if !call.title_forms.is_empty() {
                out["titleForms"] = json!(call.title_forms);
            }
            if call.approximate {
                out["approximate"] = json!(true);
            }
            out
        }))
    });
}

#[test]
fn reads_a_patchs_files_as_typescript_does() {
    orrery_vectors::load("guards/claude-pre-tool-hook.patch").check(|case| {
        let files = codex_patch_files(&case.input::<String>());
        answered(files.map(|files| {
            let files = files.into_iter().map(|(op, path)| {
                let op = match op {
                    CodexPatchOp::Add => "add",
                    CodexPatchOp::Update => "update",
                    CodexPatchOp::Delete => "delete",
                    CodexPatchOp::Move => "move",
                };
                json!({ "op": op, "path": path })
            });
            files.collect::<Vec<_>>().into()
        }))
    });
}

#[test]
fn reads_a_context_as_typescript_does() {
    let vectors = orrery_vectors::load("guards/claude-pre-tool-hook.context");
    vectors.check_values(|case| {
        let read = parse_claude_hook_context(&case.input());
        answered(read.map(|context| {
            // What was written reads back the same.
            assert_eq!(parse_claude_hook_context(&context.to_json()).as_ref(), Ok(&context));
            let mut out = context.to_json();
            // A list that is there and empty is kept by the TypeScript; here it is as if absent.
            for name in ["additionalDirectories", "memoryTools", "peerTools"] {
                if case.input::<Value>()[name] == json!([]) {
                    out[name] = json!([]);
                }
            }
            out
        }))
    });
}

#[test]
fn reads_a_frame_as_typescript_does() {
    orrery_vectors::load("guards/claude-pre-tool-hook.frame").check(|case| {
        let frame = parse_claude_pre_tool_frame(&case.input::<String>());
        answered(frame.map(|frame| {
            let mut out = json!({ "toolName": frame.tool_name, "toolInput": frame.tool_input, "cwd": frame.cwd });
            if let Some(id) = frame.tool_use_id {
                out["toolUseId"] = json!(id);
            }
            if let Some(id) = frame.session_id {
                out["sessionId"] = json!(id);
            }
            out
        }))
    });
}

#[test]
fn installs_the_hook_in_claudes_settings_as_typescript_does() {
    orrery_vectors::load("guards/claude-pre-tool-hook.settings").check(|case| {
        let input: Value = case.input();
        let list = |name: &str| serde_json::from_value::<Option<Vec<String>>>(input[name].clone()).expect("a list");
        answered(claude_pre_tool_hook_settings(&ClaudePreToolHookCommand {
            command: input["command"].as_str().expect("a command").into(),
            args: list("args").unwrap_or_default(),
            attest_args: list("attestArgs"),
        }))
    });
}

#[test]
fn signs_a_receipt_as_typescript_does() {
    orrery_vectors::load("guards/claude-pre-tool-hook.receipt").check(|case| {
        let input: Value = case.input();
        let text = |name: &str| input[name].as_str().expect("text");
        Answer::json(&codex_probe_receipt(text("key"), text("nonce")))
    });
}

#[cfg(unix)]
#[test]
fn answers_a_call_as_typescript_does() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    // As values: only the order of a telemetry line's fields differs, and the daemon reads it by name.
    orrery_vectors::load("guards/claude-pre-tool-hook.answers").check_values(|case| {
        let dir = Dir::new();
        for name in ["config/auth", "config/.orrery", "work/sub", "extra"] {
            dir.mkdir(name);
        }
        dir.link(&dir.at("config/.orrery"), "work/lnk");
        dir.link(dir.path(), "work/up");
        let input: Value = case.input();
        let placed = |name: &str| js::stringify(&input[name]).replace('@', dir.path());
        let mut args = vec![dir.write("config/context.json", placed("context"))];
        if let Some(sidecar) = input["sidecar"].as_str() {
            dir.write("config/orrery.permissions.json", sidecar);
        }
        if input["codex"] == true {
            args.insert(0, "--codex".into());
        }
        let out = runtime.block_on(run_claude_pre_tool_hook(&args, &placed("frame")));
        let line = out.telemetry.map_or_else(
            || json!({}),
            |(_, line)| {
                assert!(line.latency_ms >= 0.0);
                assert!(orrery_js::date::parse(&line.at).is_some());
                let mut line = js::to_value(&line);
                let fields = line.as_object_mut().expect("an object");
                fields.shift_remove("at");
                fields.shift_remove("latencyMs");
                line
            },
        );
        let out = json!({ "exitCode": out.exit_code, "stdout": out.stdout, "stderr": out.stderr, "line": line });
        Answer::Output(js::stringify(&out).replace(dir.path(), "@"))
    });
}
