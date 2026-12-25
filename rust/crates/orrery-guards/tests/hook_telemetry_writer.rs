//! The hook side of tool-call telemetry (#1000): the pre-tool hook records each call it answers, for
//! both its Claude and Codex dialects, into the spool Orrery made beside its context, and only there.
//! Recording never changes an answer: the line is written after the answer is out, and a line that
//! cannot be written is simply not written.
//!
//! Ported from packages/agents/test/hook-telemetry-writer-1000.test.ts. Its "fitting a line" is in
//! `src/hook_telemetry/tests.rs` and "the session's spool" in `native_tool_hook_session.rs`. In the
//! TypeScript a line's builder can throw; here it cannot fail.
#![cfg(unix)]

mod common;

use std::cell::RefCell;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::{Dir, Value, json, local, read};
use orrery_contracts::agents::{HookTelemetrySource as _, ProtectedPaths};
use orrery_guards::claude_pre_tool_hook::{ClaudePreToolHookResult, run_claude_pre_tool_hook};
use orrery_guards::hook_telemetry::{
    HookTelemetrySpool, OpenHookTelemetrySpoolOptions, open_hook_telemetry_spool, record_hook_telemetry,
};
use orrery_guards::permissions::permission_policy_path;
use orrery_guards::pre_tool_hook_program::PRE_TOOL_HOOK_ENTRY;
use orrery_js::json as js;

const PROGRAM: &str = env!("CARGO_BIN_EXE_pre-tool-hook-test-program");

struct World {
    dir: Dir,
    context_file: String,
    spool: HookTelemetrySpool,
    got: Rc<RefCell<Vec<Value>>>,
}

/// A session whose hook keeps telemetry. Use it inside `local`.
async fn world() -> World {
    let dir = Dir::new();
    for made in ["work", "config", "store/private-execution/tool-hooks"] {
        dir.mkdir(made);
    }
    let hooks = dir.at("store/private-execution/tool-hooks");
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&hooks, private).expect("private");
    let spool = open_hook_telemetry_spool(OpenHookTelemetrySpoolOptions {
        dir: hooks.clone(),
        protected_paths: ProtectedPaths {
            no_access: vec![dir.at("store/private-execution")],
            ..ProtectedPaths::default()
        },
        on_report: None,
    })
    .await
    .expect("a spool");
    let got = Rc::new(RefCell::new(Vec::new()));
    let lines = got.clone();
    spool.attach(Rc::new(move |some| {
        lines.borrow_mut().extend(some.iter().map(js::to_value));
        Box::pin(async { Ok(()) })
    }));
    let world = World {
        context_file: format!("{hooks}/context.json"),
        dir,
        spool,
        got,
    };
    world.write(&world.context());
    world
}

impl World {
    fn context(&self) -> Value {
        json!({
            "version": 1,
            "agentId": "claude",
            "permissions": {
                "rules": [{ "match": { "kind": "execute", "titlePattern": "^ls$" }, "decision": "allow" }],
            },
            "permissionFiles": [permission_policy_path(&self.dir.at("config"))],
            "workspaceCwd": self.dir.at("work"),
            "protectedPaths": { "readOnly": [], "noAccess": [self.dir.at("store/private-execution")] },
            "telemetry": self.spool.target(),
        })
    }

    fn write(&self, context: &Value) {
        std::fs::write(&self.context_file, js::stringify(context)).expect("written");
    }

    fn write_without_telemetry(&self) {
        let mut context = self.context();
        context.as_object_mut().expect("an object").shift_remove("telemetry");
        self.write(&context);
    }

    fn write_telemetry(&self, telemetry: Value) {
        let mut context = self.context();
        context["telemetry"] = telemetry;
        self.write(&context);
    }

    fn frame(&self, tool: &str, input: Value, id: &str) -> String {
        js::stringify(&json!({
            "session_id": "s",
            "cwd": self.dir.at("work"),
            "hook_event_name": "PreToolUse",
            "tool_name": tool,
            "tool_input": input,
            "tool_use_id": id,
        }))
    }

    fn bash(&self, command: &str) -> String {
        self.frame("Bash", json!({ "command": command }), "toolu_1")
    }

    fn args(&self, dialect: &[&str]) -> Vec<String> {
        let args = dialect.iter().copied().chain([self.context_file.as_str()]);
        args.map(str::to_owned).collect()
    }

    /// Run the hook, then record its line the way the hook program does, and drain.
    async fn hook_and_drain(&self, dialect: &[&str], input: &str) -> ClaudePreToolHookResult {
        let result = run_claude_pre_tool_hook(&self.args(dialect), input).await;
        if let Some((target, line)) = &result.telemetry {
            record_hook_telemetry(target, line);
        }
        self.spool.drain().await;
        result
    }

    fn fields(&self, names: &[&str]) -> Vec<Vec<Value>> {
        let got = self.got.borrow();
        let of = |line: &Value| names.iter().map(|name| line[name].clone()).collect();
        got.iter().map(of).collect()
    }

    fn nothing_recorded(&self) -> bool {
        self.got.borrow().is_empty()
    }
}

const CLAUDE: &[&str] = &[];
const CODEX: &[&str] = &["--codex"];

mod what_the_hook_records {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn a_claude_calls_answer_with_its_kind_title_input_and_reason() {
        local(async {
            let w = world().await;
            let ls = w.frame("Bash", json!({ "command": "ls" }), "toolu_a");
            let allowed = w.hook_and_drain(CLAUDE, &ls).await;
            assert_eq!((allowed.exit_code, allowed.stdout.as_str()), (0, ""));
            let rm = w.frame("Bash", json!({ "command": "rm -rf x" }), "toolu_b");
            let asked = w.hook_and_drain(CLAUDE, &rm).await;
            assert!(asked.stdout.contains(r#""permissionDecision":"ask""#));
            let names = ["v", "tool", "toolUseId", "kind", "title", "input", "decision", "rule"];
            let line = |id: &str, command: &str, decision: &str| {
                let input = json!({ "command": command });
                [
                    json!(1),
                    json!("Bash"),
                    json!(id),
                    json!("execute"),
                    json!(command),
                    input,
                    json!(decision),
                    json!("policy"),
                ]
                .to_vec()
            };
            assert_eq!(
                w.fields(&names),
                [line("toolu_a", "ls", "allow"), line("toolu_b", "rm -rf x", "ask")]
            );
            // What was drained was read as a line, which holds it to the schema.
            assert!(
                w.got
                    .borrow()
                    .iter()
                    .all(|line| line["latencyMs"].as_f64() >= Some(0.0))
            );
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_codex_call_too_with_the_policys_answer_though_the_hook_blocks_an_ask_for_codex() {
        local(async {
            let w = world().await;
            assert_eq!(w.hook_and_drain(CODEX, &w.bash("rm -rf x")).await.exit_code, 2);
            assert_eq!(w.fields(&["tool", "decision", "rule"]), [["Bash", "ask", "policy"]]);
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn nothing_for_orrerys_own_codex_startup_probe() {
        local(async {
            let w = world().await;
            let id = format!("orrery-hook-probe:{}", "a".repeat(32));
            let probe = w.frame("Bash", json!({ "command": "orrery-probe" }), &id);
            let probe = w.hook_and_drain(CODEX, &probe).await;
            assert_eq!(probe.exit_code, 2);
            assert_eq!(probe.telemetry, None);
            assert!(w.nothing_recorded());
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_hooks_own_failure_as_a_block_once_its_context_is_read() {
        local(async {
            let w = world().await;
            assert_eq!(w.hook_and_drain(CLAUDE, "not json").await.exit_code, 2);
            let names = ["tool", "decision", "rule", "hookError"];
            let failure = ["(unreadable)", "block", "hook-error", "tool call input is not JSON"];
            assert_eq!(w.fields(&names), [failure]);
            assert_eq!(w.got.borrow()[0].get("input"), None);
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_call_the_hook_cannot_decide_with_what_it_was() {
        local(async {
            let w = world().await;
            let patch = json!({ "command": "*** Begin Patch\n*** Environment ID: other\n*** End Patch\n" });
            let frame = w.frame("apply_patch", patch.clone(), "toolu_1");
            assert_eq!(w.hook_and_drain(CODEX, &frame).await.exit_code, 2);
            let line = [json!("apply_patch"), json!("block"), patch];
            assert_eq!(w.fields(&["tool", "decision", "input"]), [line]);
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn nothing_without_telemetry_in_the_context_or_for_a_spool_anywhere_but_beside_it() {
        local(async {
            let w = world().await;
            w.write_without_telemetry();
            assert_eq!(w.hook_and_drain(CLAUDE, &w.bash("ls")).await.telemetry, None);
            let mut elsewhere = js::to_value(w.spool.target());
            elsewhere["file"] = json!(w.dir.at("elsewhere.spool"));
            w.write_telemetry(elsewhere);
            assert_eq!(w.hook_and_drain(CLAUDE, &w.bash("ls")).await.telemetry, None);
            assert!(w.nothing_recorded());
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn it_blocks_on_telemetry_in_its_context_that_is_not_orrerys_shape() {
        local(async {
            let w = world().await;
            let file = w.spool.file();
            for telemetry in [
                json!("yes"),
                json!({ "file": "relative.spool", "dev": "1", "ino": "2" }),
                json!({ "file": file, "dev": 1, "ino": "2" }),
                json!({ "file": file, "dev": "1", "ino": "-2" }),
            ] {
                w.write_telemetry(telemetry);
                let blocked = w.hook_and_drain(CLAUDE, &w.bash("ls")).await;
                assert_eq!(blocked.exit_code, 2);
                // The context was not read, so there is no spool to trust: nothing is recorded.
                assert_eq!(blocked.telemetry, None);
            }
            assert!(w.nothing_recorded());
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn nothing_into_a_spool_whose_identity_is_not_the_one_in_the_context() {
        local(async {
            let w = world().await;
            let mut other = js::to_value(w.spool.target());
            other["ino"] = json!("1");
            w.write_telemetry(other);
            assert!(w.hook_and_drain(CLAUDE, &w.bash("ls")).await.telemetry.is_some());
            // The writer checks the open file against the recorded identity, and skips the line.
            assert!(w.nothing_recorded());
        })
        .await;
    }
}

mod the_hook_process {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Ended {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    }

    fn silent() -> Ended {
        Ended {
            code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        }
    }

    impl World {
        fn run(&self, dialect: &[&str], input: &str, env: &[(&str, &str)]) -> Ended {
            let mut child = Command::new(PROGRAM)
                .arg(PRE_TOOL_HOOK_ENTRY)
                .args(self.args(dialect))
                .envs(env.iter().copied())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("the hook");
            let mut stdin = child.stdin.take().expect("stdin");
            stdin.write_all(input.as_bytes()).expect("read whole");
            drop(stdin);
            let output = child.wait_with_output().expect("an end");
            Ended {
                code: output.status.code(),
                stdout: String::from_utf8(output.stdout).expect("text"),
                stderr: String::from_utf8(output.stderr).expect("text"),
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn answers_exactly_as_without_telemetry_and_appends_the_line_after() {
        local(async {
            let w = world().await;
            let asked = w.run(CLAUDE, &w.bash("rm -rf x"), &[]);
            assert_eq!(asked.code, Some(0));
            assert!(asked.stdout.contains(r#""permissionDecision":"ask""#));
            assert_eq!(w.run(CLAUDE, &w.bash("ls"), &[]), silent());
            // The lines are written by detached recorders, which the hook does not wait for.
            for _ in 0..100 {
                w.spool.drain().await;
                if w.got.borrow().len() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let mut lines = w.fields(&["title", "decision"]);
            lines.sort_by_key(|line| line[0].to_string());
            assert_eq!(lines, [["ls", "allow"], ["rm -rf x", "ask"]]);
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn answers_as_before_and_exits_at_once_when_a_fifo_stands_where_the_spool_was() {
        local(async {
            for dialect in [CLAUDE, CODEX] {
                let w = world().await;
                std::fs::remove_file(w.spool.file()).expect("removed");
                let made = Command::new("mkfifo").args(["-m", "600", w.spool.file()]).status();
                assert!(made.expect("mkfifo").success());
                let started = Instant::now();
                assert_eq!(w.run(dialect, &w.bash("ls"), &[]), silent());
                assert!(started.elapsed() < Duration::from_secs(5));
            }
        })
        .await;
    }

    /// The whole answer arrives, and the hook exits, while recording never completes.
    async fn answers_while_its_recorder_is_stuck(dialect: &[&str], code: i32, stdout: &str, stderr: &str) {
        let w = world().await;
        // Without telemetry: the answer as it is.
        w.write_without_telemetry();
        let plain = w.run(dialect, &w.bash("rm -rf x"), &[]);
        w.write(&w.context());
        // The recorder says its process id here and then does nothing for good.
        let marker = w.dir.at("recorder-started");
        let started = Instant::now();
        let hung = w.run(dialect, &w.bash("rm -rf x"), &[("ORRERY_TEST_STUCK_RECORDER", &marker)]);
        assert!(started.elapsed() < Duration::from_secs(5));
        // The hook has exited and closed its streams; the recorder it started is still stuck.
        let mut pid = None;
        for _ in 0..100 {
            pid = std::fs::read_to_string(&marker)
                .ok()
                .and_then(|text| text.parse::<u32>().ok());
            if pid.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let pid = pid.expect("the recorder started").to_string();
        let kill = |signal: &str| {
            Command::new("kill")
                .args([signal, &pid])
                .status()
                .expect("kill")
                .success()
        };
        assert!(kill("-0"), "the recorder has ended");
        assert!(kill("-9"));
        assert_eq!(hung, plain);
        assert_eq!(hung.code, Some(code));
        assert!(hung.stdout.contains(stdout) && hung.stderr.contains(stderr), "{hung:?}");
        if !stdout.is_empty() {
            let answer = js::parse(&hung.stdout).expect("the whole answer");
            assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "ask");
        }
        assert_eq!(read(w.spool.file()), "");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn answers_claude_whole_while_its_recorder_is_stuck() {
        local(answers_while_its_recorder_is_stuck(
            CLAUDE,
            0,
            r#""permissionDecision":"ask""#,
            "",
        ))
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn answers_codex_whole_while_its_recorder_is_stuck() {
        local(answers_while_its_recorder_is_stuck(CODEX, 2, "", "Blocked by Orrery")).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn answers_the_same_when_the_spool_is_gone() {
        local(async {
            let w = world().await;
            std::fs::remove_file(w.spool.file()).expect("removed");
            assert_eq!(w.run(CLAUDE, &w.bash("ls"), &[]), silent());
            let left = std::fs::read_dir(w.dir.at("store/private-execution/tool-hooks")).expect("a directory");
            let left: Vec<_> = left.map(|entry| entry.expect("an entry").file_name()).collect();
            assert_eq!(left, ["context.json"]);
        })
        .await;
    }
}
