//! The hook as the process an agent starts (#704): what it writes, how it exits, and that no way out
//! but its own answer can let a call through.
//!
//! Ported from "the hook process" and "the hook process's output guard" in
//! packages/agents/test/claude-pre-tool-hook-704.test.ts, and the process half of
//! hook-telemetry-writer-1000.test.ts.
#![cfg(unix)]

mod common;

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{Dir, Value, json, read};
use orrery_guards::claude_pre_tool_hook::CLAUDE_PRE_TOOL_FRAME_LIMIT;
use orrery_guards::pre_tool_hook_program::PRE_TOOL_HOOK_ENTRY;
use orrery_js::json as js;

const PROGRAM: &str = env!("CARGO_BIN_EXE_pre-tool-hook-test-program");

#[derive(Debug, PartialEq)]
struct Ended {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn ended(code: i32, stdout: &str) -> Ended {
    Ended {
        code: Some(code),
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

fn start(args: &[&str], input: &str) -> Ended {
    let mut child = Command::new(PROGRAM)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program");
    // The program may leave before it has read everything.
    let _ = child.stdin.take().expect("stdin").write_all(input.as_bytes());
    let output = child.wait_with_output().expect("an end");
    Ended {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("text"),
        stderr: String::from_utf8(output.stderr).expect("text"),
    }
}

fn hook(args: &[&str], input: &str) -> Ended {
    start(&[&[PRE_TOOL_HOOK_ENTRY], args].concat(), input)
}

/// A session's directory: its workspace, and its context file with `more` in it.
fn session(more: Value) -> (Dir, String) {
    let dir = Dir::new();
    let mut context = json!({
        "version": 1,
        "agentId": "claude",
        "permissions": { "rules": [] },
        "permissionFiles": [dir.at("config/orrery.permissions.json")],
        "workspaceCwd": dir.mkdir("work"),
    });
    for (name, value) in more.as_object().expect("an object") {
        context[name] = value.clone();
    }
    let file = dir.write("config/context.json", js::stringify(&context));
    (dir, file)
}

fn frame(dir: &Dir, tool: &str, input: Value) -> String {
    js::stringify(&json!({
        "session_id": "claude-session",
        "cwd": dir.at("work"),
        "hook_event_name": "PreToolUse",
        "tool_name": tool,
        "tool_input": input,
        "tool_use_id": "toolu_1",
    }))
}

#[test]
fn answers_on_stdout_and_exit_code_as_claude_code_reads_them() {
    let (dir, file) = session(json!({}));
    let asked = hook(&[&file], &frame(&dir, "Bash", json!({ "command": "ls" })));
    assert_eq!((asked.code, asked.stderr.as_str()), (Some(0), ""));
    assert!(asked.stdout.ends_with("}\n"));
    let answer = js::parse(&asked.stdout).expect("JSON");
    assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "ask");

    let deferred = frame(&dir, "Read", json!({ "file_path": dir.at("work/a") }));
    assert_eq!(hook(&[&file], &deferred), ended(0, ""));

    let broken = hook(&[&file], "not json");
    assert_eq!((broken.code, broken.stdout.as_str()), (Some(2), ""));
    assert!(broken.stderr.contains("tool call input is not JSON"));
}

#[test]
fn answers_codex_on_stderr_and_exit_code() {
    let (dir, file) = session(json!({}));
    let asked = hook(&["--codex", &file], &frame(&dir, "Bash", json!({ "command": "ls" })));
    assert_eq!((asked.code, asked.stdout.as_str()), (Some(2), ""));
    assert!(
        asked
            .stderr
            .starts_with("Blocked by Orrery: its policy asks a person first")
    );
}

#[test]
fn refuses_stdin_over_the_limit_at_the_read_before_deciding_anything() {
    // A frame whose first bytes are a complete, allowed call, padded past the limit with
    // whitespace: a reader that kept only what fitted would hand on a decidable frame.
    let (dir, file) = session(json!({}));
    let allowed = frame(&dir, "Read", json!({ "file_path": dir.at("work/a") }));
    let result = hook(&[&file], &(allowed + &" ".repeat(CLAUDE_PRE_TOOL_FRAME_LIMIT)));
    assert_eq!((result.code, result.stdout.as_str()), (Some(2), ""));
    assert_eq!(result.stderr, "Blocked by Orrery: tool call is too large to check.\n");
}

#[test]
fn decides_a_frame_exactly_at_the_limit() {
    let (dir, file) = session(json!({}));
    let allowed = frame(&dir, "Read", json!({ "file_path": dir.at("work/a") }));
    let room = CLAUDE_PRE_TOOL_FRAME_LIMIT - allowed.len();
    assert_eq!(hook(&[&file], &(allowed + &" ".repeat(room))), ended(0, ""));
}

#[test]
fn attests_the_process_that_ran_it() {
    let (_dir, file) = session(json!({}));
    let started = r#"{"hook_event_name":"SessionStart","source":"startup"}"#;
    assert_eq!(hook(&["--attest", &file], started), ended(0, ""));
    let record = format!(r#"{{"version":1,"pid":{}}}"#, std::process::id());
    assert_eq!(read(&format!("{file}.runtime.json")), record);
}

// Claude Code lets a call through when a hook exits 0 with stdout that is not JSON, and
// when it exits 0 with nothing; neither may happen except as the hook's own answer.
#[test]
fn blocks_printing_nothing_when_something_else_reaches_stdout() {
    for name in ["stray-log", "stray-write", "stray-flood"] {
        let result = start(&[name], "");
        assert_eq!((result.code, result.stdout.as_str()), (Some(2), ""), "{name}");
        assert!(result.stderr.contains("Blocked by Orrery"), "{name}");
    }
}

#[test]
fn blocks_when_the_process_leaves_without_answering() {
    for name in ["early-exit", "no-answer", "crash", "crash-aside"] {
        let result = start(&[name], "");
        assert_eq!((result.code, result.stdout.as_str()), (Some(2), ""), "{name}");
        // Codex blocks on exit 2 only when stderr says why.
        let why = "Blocked by Orrery: the hook stopped before it answered.\n";
        assert!(result.stderr.ends_with(why), "{name}: {}", result.stderr);
    }
}

#[test]
fn passes_the_hooks_own_answer_through_untouched() {
    assert_eq!(start(&["answers"], ""), ended(0, ""));
    assert_eq!(start(&["answers", "{\"x\":1}\n"], ""), ended(0, "{\"x\":1}\n"));
    let crashed = start(&["answers-then-crashes", "{\"x\":1}\n"], "");
    assert_eq!((crashed.code, crashed.stdout.as_str()), (Some(0), "{\"x\":1}\n"));
}

/// Until `ready` gives something, for at most five seconds.
fn eventually<T>(mut ready: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < until, "nothing came");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn hands_the_telemetry_line_to_a_recorder_of_its_own() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let (dir, file) = session(json!({}));
    let spool = dir.write("config/spool.jsonl", "");
    std::fs::set_permissions(&spool, std::fs::Permissions::from_mode(0o600)).expect("private");
    let made = std::fs::metadata(&spool).expect("a file");
    let mut context = js::parse(&read(&file)).expect("JSON");
    context["telemetry"] = json!({ "file": spool, "dev": made.dev().to_string(), "ino": made.ino().to_string() });
    std::fs::write(&file, js::stringify(&context)).expect("written");

    let asked = hook(&[&file], &frame(&dir, "Bash", json!({ "command": "ls" })));
    assert_eq!((asked.code, asked.stderr.as_str()), (Some(0), ""));
    let line = eventually(|| Some(read(&spool)).filter(|text| text.ends_with('\n')));
    let line = js::parse(line.trim_end()).expect("one line");
    assert_eq!(line["tool"], "Bash");
    assert_eq!(line["decision"], "ask");
    assert_eq!(line["toolUseId"], "toolu_1");
    assert_eq!(line["input"], json!({ "command": "ls" }));
}
