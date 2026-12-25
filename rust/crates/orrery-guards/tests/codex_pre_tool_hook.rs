//! Orrery's pre-tool hook answering Codex (#705): the same policy as for Claude, read from the
//! frames Codex 0.171 sends, and answered the only way Codex blocks on (exit 2), since an
//! `ask`, an `allow`, exit 1 and unreadable output all let a Codex call run. The real Codex is
//! in `packages/cli/test/codex-hook-acceptance-705.test.ts`.
//!
//! Ported from packages/agents/test/codex-pre-tool-hook-705.test.ts. What a patch's files are and how
//! calls are projected is held to the TypeScript in `claude_pre_tool_hook.rs`.
#![cfg(unix)]
// Several of these read a process as only Linux shows it.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod common;

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{Dir, Value, configured, json, local, read};
use orrery_base::{AbortController, AbortSignal};
use orrery_contracts::agents::{HookTelemetrySource as _, ProtectedPaths};
use orrery_guards::claude_pre_tool_hook::{
    ClaudeHookContext, ClaudePreToolHookResult, codex_probe_receipt, run_claude_pre_tool_hook,
};
use orrery_guards::codex_hook_list::codex_hook_list_problem;
use orrery_guards::hook_telemetry::{OpenHookTelemetrySpoolOptions, open_hook_telemetry_spool};
use orrery_guards::native_tool_hook_session::*;
use orrery_guards::permissions::permission_policy_path;
use orrery_guards::pre_tool_hook_program::{CODEX_HOOK_OUTPUT_LIMIT, PRE_TOOL_HOOK_ENTRY};
use orrery_js::json as js;
use orrery_vectors::Answer;

/// The program a session names as the daemon's own.
const RUNTIME: &str = env!("CARGO_BIN_EXE_pre-tool-hook-test-program");

/// The probe key written into each test's context file.
fn probe_key() -> String {
    "ab".repeat(32)
}

/// The shell the probe runs a command in, as Codex runs a hook in a `sh` login shell.
fn sh() -> HookShell {
    shell("/bin/sh")
}

fn shell(program: &str) -> HookShell {
    HookShell {
        program: program.into(),
        args: vec!["-c".into()],
    }
}

struct World {
    dir: Dir,
    context: ClaudeHookContext,
    file: String,
}

const HOOKS: &str = "config/.orrery/private-execution/tool-hooks";

fn world() -> World {
    let dir = Dir::new();
    let sidecar = permission_policy_path(&dir.at("config"));
    let context = ClaudeHookContext {
        agent_id: "codex".into(),
        permissions: configured(json!({ "rules": [] })),
        permission_files: vec![sidecar.clone()],
        workspace_cwd: dir.mkdir("work"),
        additional_directories: vec![],
        protected_paths: Some(ProtectedPaths {
            read_only: vec![dir.at("config/orrery.config.yaml"), sidecar, dir.at("config/.orrery")],
            no_access: vec![dir.at("config/auth"), dir.at("config/.orrery/private-execution")],
            agent_areas: None,
        }),
        probe_key: Some(probe_key()),
        telemetry: None,
        memory_tools: vec![],
        peer_tools: vec![],
    };
    let file = dir.write(&format!("{HOOKS}/ctx.json"), js::stringify(&context.to_json()));
    World { dir, context, file }
}

impl World {
    fn rewrite(&self) {
        std::fs::write(&self.file, js::stringify(&self.context.to_json())).expect("written");
    }

    fn permissions(&mut self, permissions: Value) {
        self.context.permissions = configured(permissions);
        self.rewrite();
    }

    /// A frame as Codex 0.171 sends it (observed: `tool_name` `Bash` for its shell).
    fn frame_with(&self, tool: &str, input: Value, id: &str) -> String {
        js::stringify(&json!({
            "session_id": "codex-session",
            "turn_id": "turn",
            "transcript_path": "/dev/null",
            "cwd": self.context.workspace_cwd,
            "hook_event_name": "PreToolUse",
            "model": "gpt-test",
            "permission_mode": "bypassPermissions",
            "tool_name": tool,
            "tool_input": input,
            "tool_use_id": id,
        }))
    }

    fn frame(&self, tool: &str, input: Value) -> String {
        self.frame_with(tool, input, "call_1")
    }

    async fn codex(&self, input: &str) -> ClaudePreToolHookResult {
        run_claude_pre_tool_hook(&["--codex".into(), self.file.clone()], input).await
    }

    fn command(&self) -> String {
        codex_pre_tool_hook_command(RUNTIME, PRE_TOOL_HOOK_ENTRY, &self.file)
    }

    fn probing(&self, command: &str) -> ProbeCodexHook {
        ProbeCodexHook {
            command: command.into(),
            cwd: self.context.workspace_cwd.clone(),
            context_file: self.file.clone(),
            probe_key: probe_key(),
            shell: sh(),
            env: None,
            timeout_ms: None,
            signal: None,
        }
    }

    async fn probe(&self, command: &str) -> CodexProbe {
        local(probe_codex_hook(self.probing(command))).await
    }

    fn checking(&self, runtime: &str) -> CheckCodexFailClosedLine {
        CheckCodexFailClosedLine {
            runtime: runtime.into(),
            cwd: self.context.workspace_cwd.clone(),
            shell: sh(),
            env: None,
            signal: None,
        }
    }
}

fn patch(lines: &[&str]) -> String {
    [&["*** Begin Patch"], lines, &["*** End Patch", ""]]
        .concat()
        .join("\n")
}

fn allowed() -> ClaudePreToolHookResult {
    ClaudePreToolHookResult {
        exit_code: 0,
        stdout: String::new(),
        stderr: String::new(),
        telemetry: None,
    }
}

#[tokio::test]
async fn refuses_to_read_a_patch_that_names_another_environment() {
    let w = world();
    let command = patch(&["*** Environment ID: remote", "*** Add File: a", "+x"]);
    let result = w.codex(&w.frame("apply_patch", json!({ "command": command }))).await;
    assert_eq!(result.exit_code, 2);
    assert!(result.stderr.contains("another environment"));
}

#[tokio::test]
async fn allows_with_exit_0_and_nothing_else() {
    let mut w = world();
    let rule = json!({ "match": { "kind": "execute", "titlePattern": "^ls$" }, "decision": "allow" });
    w.permissions(json!({ "rules": [rule] }));
    let ls = w.frame("Bash", json!({ "command": "ls" }));
    assert_eq!(w.codex(&ls).await, allowed());
}

#[tokio::test]
async fn blocks_a_deny_with_exit_2_and_the_reason_on_stderr() {
    let mut w = world();
    let rule = json!({ "match": { "kind": "execute", "titlePattern": "^rm " }, "decision": "deny" });
    w.permissions(json!({ "rules": [rule] }));
    let result = w.codex(&w.frame("Bash", json!({ "command": "rm -rf x" }))).await;
    assert_eq!((result.exit_code, result.stdout.as_str()), (2, ""));
    assert!(result.stderr.contains("Denied by Orrery"));
}

#[tokio::test]
async fn blocks_an_ask_since_codex_cannot_pause_a_call_for_a_person() {
    let w = world();
    let result = w.codex(&w.frame("Bash", json!({ "command": "make deploy" }))).await;
    assert_eq!((result.exit_code, result.stdout.as_str()), (2, ""));
    assert!(result.stderr.contains("cannot pause"));
}

#[tokio::test]
async fn blocks_a_patch_that_touches_orrerys_own_files_among_others() {
    let mut w = world();
    w.permissions(json!({ "default": "allow", "rules": [] }));
    let own = format!("*** Update File: {}", w.context.permission_files[0]);
    let command = patch(&["*** Add File: ok.txt", "+x", &own, "@@", "-a", "+b"]);
    let result = w.codex(&w.frame("apply_patch", json!({ "command": command }))).await;
    assert_eq!(result.exit_code, 2);
    assert!(result.stderr.contains("Orrery's own files"));
}

fn nonce() -> String {
    "12".repeat(16)
}

#[tokio::test]
async fn a_receipt_is_signed_only_for_a_probes_frame_that_the_hook_decided_to_block() {
    let w = world();
    let id = format!("orrery-hook-probe:{}", nonce());
    let blocked = w
        .codex(&w.frame_with("view_image", json!({ "path": w.file }), &id))
        .await;
    assert_eq!(blocked.exit_code, 2);
    let receipt = codex_probe_receipt(&probe_key(), &nonce());
    assert!(blocked.stderr.split('\n').any(|line| line == receipt));
}

#[tokio::test]
async fn a_receipt_is_not_given_for_an_allow_for_another_id_or_without_a_key() {
    let mut w = world();
    let id = format!("orrery-hook-probe:{}", nonce());
    w.permissions(json!({ "default": "allow", "rules": [] }));
    let image = json!({ "path": w.dir.at("work/x.png") });
    assert_eq!(w.codex(&w.frame_with("view_image", image, &id)).await, allowed());
    w.permissions(json!({ "rules": [] }));
    let own = json!({ "path": w.file });
    for other in ["call_1", &format!("{id}x"), "orrery-hook-probe:"] {
        let result = w.codex(&w.frame_with("view_image", own.clone(), other)).await;
        assert_eq!(result.exit_code, 2, "{other}");
        assert!(!result.stderr.contains("orrery-hook-receipt"), "{other}");
    }
    w.context.probe_key = None;
    w.rewrite();
    let result = w.codex(&w.frame_with("view_image", own, &id)).await;
    assert_eq!(result.exit_code, 2);
    assert!(!result.stderr.contains("orrery-hook-receipt"));
}

#[tokio::test]
async fn a_receipt_is_not_given_when_the_hook_cannot_decide() {
    let mut w = world();
    let id = format!("orrery-hook-probe:{}", nonce());
    let probe = w.frame_with("view_image", json!({ "path": w.file }), &id);
    let cut = w.codex(&probe[..probe.len() - 1]).await;
    assert_eq!(cut.exit_code, 2);
    assert!(!cut.stderr.contains("orrery-hook-receipt"));
    w.context.probe_key = Some("short".into());
    w.rewrite();
    assert!(!w.codex(&probe).await.stderr.contains("orrery-hook-receipt"));
}

#[derive(Debug, PartialEq)]
struct Ended {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Runs a command line as Codex does.
fn run_command(shell: &str, command: &str, cwd: &str, input: &str) -> Ended {
    use std::io::Write as _;
    let mut child = Command::new(shell)
        .args(["-c", command])
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("a shell");
    // A line that exits without reading stdin can close the pipe first.
    let _ = child.stdin.take().expect("stdin").write_all(input.as_bytes());
    let output = child.wait_with_output().expect("an end");
    Ended {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("text"),
        stderr: String::from_utf8(output.stderr).expect("text"),
    }
}

/// Codex runs the hook in the account's login shell: bash, zsh or sh (`codex_hook_shell`).
fn shells() -> Vec<&'static str> {
    let known = ["/bin/sh", "/bin/bash", "/bin/dash", "/bin/zsh"];
    known.into_iter().filter(|shell| Path::new(shell).exists()).collect()
}

/// Run the installed command line as Codex does, with a stand-in for Orrery's program.
fn run_line(w: &World, body: Option<&str>, shell: &str) -> Ended {
    let script = w.dir.at("program.sh");
    let missing = w.dir.at("no-such-runtime");
    if let Some(body) = body {
        w.dir.write("program.sh", body);
    }
    let runtime = if body.is_some() { "/bin/sh" } else { &missing };
    let command = codex_pre_tool_hook_command(runtime, &script, &w.file);
    run_command(shell, &command, &w.context.workspace_cwd, "{}")
}

fn ended(code: i32, stderr: &str) -> Ended {
    Ended {
        code: Some(code),
        stdout: String::new(),
        stderr: stderr.into(),
    }
}

fn receipt_line() -> String {
    format!("orrery-hook-receipt: {}", "0123456789abcdef".repeat(4))
}

#[test]
fn the_line_passes_on_orrerys_allow_and_orrerys_block_and_nothing_else() {
    if !orrery_testkit::has_timeout() {
        return;
    }
    let w = world();
    let receipt = receipt_line();
    for shell in shells() {
        let run = |body: &str| run_line(&w, Some(body), shell);
        assert_eq!(run("cat >/dev/null; exit 0"), ended(0, ""), "{shell}");
        // Only the verdict's capture is capped: the program may write other files (a telemetry
        // spool) past the limit.
        let (spool, more) = (w.dir.at("spool"), 4 * CODEX_HOOK_OUTPUT_LIMIT);
        let writes = format!("cat >/dev/null; head -c {more} /dev/zero >'{spool}'; exit 0");
        assert_eq!(run(&writes), ended(0, ""), "{shell}");
        assert_eq!(std::fs::metadata(&spool).expect("a file").len(), more as u64);
        assert_eq!(
            run("cat >/dev/null; echo 'Denied by Orrery: its policy.' >&2; exit 2"),
            ended(2, "Denied by Orrery: its policy.\n"),
            "{shell}"
        );
        assert_eq!(
            run(&format!(
                "cat >/dev/null; printf 'Blocked by Orrery: a.\\n{receipt}\\n' >&2; exit 2"
            )),
            ended(2, &format!("Blocked by Orrery: a.\n{receipt}\n")),
            "{shell}"
        );
    }
}

#[test]
fn the_line_blocks_with_a_fixed_reason_whenever_the_program_fails() {
    let receipt = receipt_line();
    let past = 2 * CODEX_HOOK_OUTPUT_LIMIT;
    let bodies = [
        "exit 1".to_owned(),
        // Codex lets a quiet exit 2 through; the line does not.
        "exit 2".to_owned(),
        "echo 'something else' >&2; exit 2".to_owned(),
        "echo 'Denied by Orrery: x' >&2; exit 3".to_owned(),
        // An allow with output is not Orrery's allow.
        r#"echo '{"decision":"allow"}'; exit 0"#.to_owned(),
        r"printf '\n' ; exit 0".to_owned(),
        "kill -9 $$".to_owned(),
        // A block in any form but Orrery's strict one.
        "echo 'Denied by Orrery: ' >&2; exit 2".to_owned(),
        r"printf 'Denied by Orrery: a\nDenied by Orrery: b\n' >&2; exit 2".to_owned(),
        r"printf 'Denied by Orrery: a\nsomething else\n' >&2; exit 2".to_owned(),
        r"printf 'Denied by Orrery: a\norrery-hook-receipt: 00\n' >&2; exit 2".to_owned(),
        format!(
            r"printf 'Denied by Orrery: a\n{}\n' >&2; exit 2",
            receipt.to_uppercase()
        ),
        format!(r"printf 'Denied by Orrery: a\n{receipt}\n{receipt}\n' >&2; exit 2"),
        r"printf 'Denied by Orrery: a\033[2Kb\n' >&2; exit 2".to_owned(),
        r"printf 'x\nDenied by Orrery: a\n' >&2; exit 2".to_owned(),
        // Output past the limit is cut, and a cut answer is never an allow.
        format!(r"head -c {past} /dev/zero | tr '\0' x; exit 0"),
        format!(r"head -c {past} /dev/zero | tr '\0' x >&2; printf '\n0'; exit 0"),
    ];
    let failed = ended(2, &format!("{CODEX_HOOK_FAILED_REASON}\n"));
    // Each shell in a directory of its own, so that they can run at once.
    std::thread::scope(|scope| {
        for shell in shells() {
            let (bodies, failed) = (&bodies, &failed);
            scope.spawn(move || {
                let w = world();
                for body in bodies {
                    let body = format!("cat >/dev/null; {body}");
                    assert_eq!(&run_line(&w, Some(&body), shell), failed, "{shell}: {body}");
                }
                // The runtime itself is missing.
                assert_eq!(&run_line(&w, None, shell), failed, "{shell}: no runtime");
            });
        }
    });
}

#[test]
fn the_line_stops_the_program_short_of_codexs_own_timeout_and_is_one_line() {
    let command = codex_pre_tool_hook_command("/n", "/s", "/c");
    assert!(command.contains("timeout -s KILL 25 '/n' '/s' '--codex' '/c' <&3"));
    assert!(!command.contains('\n'));
}

#[tokio::test]
async fn the_line_is_checked_at_admission_and_blocks_on_this_install() {
    let w = world();
    for program in shells() {
        let check = CheckCodexFailClosedLine {
            shell: shell(program),
            ..w.checking(RUNTIME)
        };
        assert_eq!(local(check_codex_fail_closed_line(check)).await, Ok(()), "{program}");
    }
}

/// A process's state, or `None` when it is gone.
#[cfg(target_os = "linux")]
fn state_of(pid: &str) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())).ok()?;
    stat.rsplit(')').next()?.trim_start().chars().next()
}

fn stopped(detail: &str) -> Result<(), FailClosedProblem> {
    Err(FailClosedProblem {
        check: "crash",
        detail: detail.into(),
    })
}

/// A signal that says `reason` after a while.
fn cancelled_after(after: Duration, reason: &'static str) -> AbortSignal {
    let cancel = AbortController::new();
    let signal = cancel.signal();
    tokio::task::spawn_local(async move {
        tokio::time::sleep(after).await;
        cancel.abort(reason);
    });
    signal
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_check_stops_at_once_when_its_signal_aborts_with_everything_it_started() {
    let w = world();
    // A runtime that never ends: the check is mid-run when the signal aborts.
    let marker = w.dir.at("check.pid");
    let runtime = w.dir.at("hangs.sh");
    let hangs = format!("#!/bin/sh\necho $$ > '{marker}'\nexec sleep 30\n");
    orrery_testkit::write_program(&runtime, &hangs);
    let check = |signal| {
        check_codex_fail_closed_line(CheckCodexFailClosedLine {
            signal: Some(signal),
            ..w.checking(&runtime)
        })
    };
    local(async {
        let started = Instant::now();
        let cancelled = check(cancelled_after(Duration::from_millis(300), "session closed")).await;
        assert_eq!(cancelled, stopped("the session was cancelled"));
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid = read(&marker);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(matches!(state_of(&pid), None | Some('Z')));
        // At its deadline the same way, and with an aborted signal nothing starts at all.
        let late = check(AbortSignal::timeout(Duration::from_millis(200))).await;
        assert_eq!(late, stopped("the admission deadline passed"));
        std::fs::remove_file(&marker).expect("removed");
        let never = check(AbortSignal::aborted_with("gone")).await;
        assert_eq!(never, stopped("the session was cancelled"));
        assert!(!Path::new(&marker).exists());
    })
    .await;
}

#[tokio::test]
async fn the_check_refuses_an_install_where_the_line_does_not_block() {
    let w = world();
    // A shell that runs nothing: every check exits 0, which the line must never do on a failure.
    let found = ["/bin/true", "/usr/bin/true"]
        .into_iter()
        .find(|program| Path::new(program).exists());
    let nothing = CheckCodexFailClosedLine {
        shell: HookShell {
            program: found.expect("true").into(),
            args: vec![],
        },
        ..w.checking(RUNTIME)
    };
    assert_eq!(local(check_codex_fail_closed_line(nothing)).await, stopped("exit 0"));
    // With no `timeout` or `head` on the path every call is blocked, so this check passes;
    // the startup probe then refuses the session, as Orrery's own block cannot pass either.
    let no_timeout = CheckCodexFailClosedLine {
        env: Some([("PATH".to_owned(), w.dir.at("empty"))].into_iter().collect()),
        ..w.checking(RUNTIME)
    };
    assert_eq!(local(check_codex_fail_closed_line(no_timeout)).await, Ok(()));
}

#[test]
fn hashes_the_hook_the_way_codex_0_171_does() {
    // Both values were read from the real Codex 0.171 (`hooks/list` on its app server, with
    // this hook passed as a session flag), for exactly this command, so its path stays as it was read.
    let command = codex_pre_tool_hook_program("/usr/bin/node", "/opt/orca/claude-pre-tool-hook.mjs", "/x/ctx.json"); // rename-keep: the input Codex 0.171 hashed
    assert_eq!(
        codex_hook_trust_hash(&command, 10),
        "sha256:b90b4753446a395a8b1c43ebf10ba44ec9feeebeba9153a2ea3372c2f04bf306"
    );
    assert_eq!(
        codex_hook_trust_hash(&command, 30),
        "sha256:1622ba2c3880bde4c3fb2b7c8a4a6043dccad178b8cde40a3b0d8afefcd574b4"
    );
}

#[test]
fn quotes_every_word_of_the_command_for_the_shell() {
    assert_eq!(
        codex_pre_tool_hook_program("/usr/bin/node", "/opt/it's here/hook.mjs", "/x/ctx.json"),
        r"'/usr/bin/node' '/opt/it'\''s here/hook.mjs' '--codex' '/x/ctx.json'"
    );
}

#[test]
fn writes_what_codex_is_given_as_typescript_does() {
    let load = |group: &str| orrery_vectors::load(&format!("guards/native-tool-hook-session.{group}"));
    load("line").check(|case| Answer::json(&codex_fail_closed_line(&case.input::<String>())));
    load("command").check(|case| {
        let [runtime, script, file] = case.input::<[String; 3]>();
        Answer::json(&codex_pre_tool_hook_command(&runtime, &script, &file))
    });
    load("hash").check(|case| {
        let input: Value = case.input();
        Answer::json(&codex_hook_trust_hash(input["command"].as_str().expect("text"), 30))
    });
    load("flags").check(|case| Answer::json(&codex_hook_session_flags(&case.input::<String>())));
    load("config").check(|case| {
        let input: Value = case.input();
        let command = input["command"].as_str().expect("text");
        Answer::json(&codex_hook_config(input["base"].as_str(), command))
    });
}

#[test]
fn accepts_only_codexs_list_showing_exactly_orrerys_hook_as_typescript_does() {
    orrery_vectors::load("guards/native-tool-hook-session.listed").check(|case| {
        let listed: Value = case.input();
        Answer::json(&codex_hook_list_problem(listed.get("hooks"), "c"))
    });
}

#[test]
fn knows_the_shells_the_typescript_knows() {
    orrery_vectors::load("guards/native-tool-hook-session.shell").check(|case| {
        Answer::json(&match codex_hook_shell_for(Some(&case.input::<String>())) {
            Ok(shell) => json!({ "program": shell.program, "args": shell.args }),
            Err(error) => json!({ "error": error }),
        })
    });
    assert_eq!(
        codex_hook_shell_for(None),
        Err("this account has no login shell".into())
    );
}

#[tokio::test]
async fn the_probe_sees_the_real_hook_block_a_call_through_the_shell_with_its_receipt() {
    if !orrery_testkit::has_timeout() {
        return;
    }
    let w = world();
    let probe = w.probe(&w.command()).await;
    let expected = CodexProbe {
        blocked: true,
        detail: "blocked, with the hook's receipt".into(),
        diagnostics: CodexProbeDiagnostics {
            outcome: CodexProbeOutcome::Blocked,
            shell: "/bin/sh".into(),
            exit_code: Some(2),
            signal: None,
            receipt: CodexProbeReceipt::Matched,
            ..probe.diagnostics.clone()
        },
    };
    assert_eq!(probe, expected);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn keeps_the_real_hooks_telemetry_working_through_the_line() {
    // Its recorder appends to the spool (#1000).
    use std::cell::RefCell;
    use std::os::unix::fs::PermissionsExt as _;
    use std::rc::Rc;
    let mut w = world();
    let hooks = w.dir.at(HOOKS);
    std::fs::set_permissions(&hooks, std::fs::Permissions::from_mode(0o700)).expect("private");
    local(async {
        let spool = open_hook_telemetry_spool(OpenHookTelemetrySpoolOptions {
            dir: hooks,
            protected_paths: ProtectedPaths {
                no_access: vec![w.dir.at("config/.orrery/private-execution")],
                ..Default::default()
            },
            on_report: None,
        })
        .await
        .expect("a spool");
        w.context.telemetry = Some(spool.target().clone());
        w.rewrite();
        let got = Rc::new(RefCell::new(Vec::new()));
        let lines = got.clone();
        spool.attach(Rc::new(move |more| {
            lines.borrow_mut().extend(more);
            Box::pin(async { Ok(()) })
        }));
        // A call Orrery's rules deny, decided and blocked as usual.
        let frame = w.frame("view_image", json!({ "path": w.file }));
        let denied = run_command("/bin/sh", &w.command(), &w.context.workspace_cwd, &frame);
        assert_eq!(denied.code, Some(2));
        assert!(denied.stderr.starts_with("Denied by Orrery: "));
        // The detached recorder appends after the answer; wait for its line.
        for _ in 0..50 {
            if !got.borrow().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            spool.drain().await;
        }
        assert_eq!(got.borrow().len(), 1);
        spool.finish().await;
    })
    .await;
}

#[tokio::test]
async fn the_probe_does_not_take_the_real_hooks_block_as_proof_under_another_key() {
    let w = world();
    // The hook signed with the context's key; the probe expects another one.
    let probe = local(probe_codex_hook(ProbeCodexHook {
        probe_key: "cd".repeat(32),
        ..w.probing(&w.command())
    }))
    .await;
    assert!(!probe.blocked);
    assert!(probe.detail.contains("without Orrery's hook's receipt"));
}

#[tokio::test]
async fn the_probe_does_not_take_an_exit_status_alone_as_proof() {
    use CodexProbeOutcome::{Exit, NoReceipt, Overflow, Signal};
    use CodexProbeReceipt::{Absent, Mismatched};
    let w = world();
    let unsigned = format!(
        "cat >/dev/null; echo 'orrery-hook-receipt: {}' >&2; exit 2",
        "0".repeat(64)
    );
    // A receipt for a nonce of the test's choosing, replayed to a probe that picked its own.
    let old = codex_probe_receipt(&probe_key(), &"0".repeat(32));
    let replayed = format!("cat >/dev/null; echo '{old}' >&2; exit 2");
    for (command, outcome, receipt) in [
        ("true", Exit, Absent),
        ("exit 1", Exit, Absent),
        ("'/no/such/program'", Exit, Absent),
        ("kill -9 $$", Signal, Absent),
        // Exits 2 with a reason, as a block would, but is not Orrery's hook.
        (
            "cat >/dev/null; echo 'Denied by Orrery: protected' >&2; exit 2",
            NoReceipt,
            Absent,
        ),
        // Echoes the whole frame, nonce and all, back to stderr.
        ("cat >&2; exit 2", NoReceipt, Absent),
        // A receipt-shaped line that is not signed for this call.
        (&unsigned, NoReceipt, Mismatched),
        (&replayed, NoReceipt, Mismatched),
        // Says far more than the probe reads.
        (
            r"cat >/dev/null; head -c 100000 /dev/zero | tr '\0' x >&2; exit 2",
            Overflow,
            Absent,
        ),
    ] {
        let probe = w.probe(command).await;
        assert!(!probe.blocked, "{command}");
        let seen = (probe.diagnostics.outcome, probe.diagnostics.receipt);
        assert_eq!(seen, (outcome, receipt), "{command}");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_probe_refuses_at_its_deadline_even_while_a_descendant_holds_its_streams() {
    let w = world();
    let marker = w.dir.at("descendant.pid");
    let waits = format!("sleep 30 <&0 >&2 & echo $! > '{marker}'; wait");
    let commands = [
        // Never answers.
        "sleep 30",
        // Answers, but leaves a descendant holding stderr open, so the stream never closes.
        // Its shell has exited, so Orrery no longer owns that group and signals nothing.
        "(sleep 30 >&2 &); exit 2",
        // A descendant in the background holding stdin and stderr, the shell waiting on it.
        &waits,
    ];
    local(async {
        let probes = commands.map(|command| {
            let probe = probe_codex_hook(ProbeCodexHook {
                timeout_ms: Some(500),
                ..w.probing(command)
            });
            (command, probe)
        });
        let probes = probes.map(async |(command, probe)| {
            let started = Instant::now();
            let probe = probe.await;
            assert!(!probe.blocked, "{command}");
            assert!(probe.detail.contains("did not answer within 500 ms"), "{command}");
            assert_eq!(probe.diagnostics.outcome, CodexProbeOutcome::Timeout, "{command}");
            // The caller is released at the deadline, not when the descendant finally lets go.
            assert!(started.elapsed() < Duration::from_secs(5), "{command}");
        });
        futures_util::future::join_all(probes).await;
        // And while the shell still ran, its descendant went with the group Orrery owned.
        let pid = read(&marker);
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        // Gone, or a zombie its reaper has not collected yet: either way it no longer runs.
        assert!(matches!(state_of(&pid), None | Some('Z')));
    })
    .await;
}

#[tokio::test]
async fn the_probe_never_quotes_what_the_command_wrote() {
    // Fixed reason codes and bounded numbers only.
    let w = world();
    let probe = w
        .probe(&format!(
            r"cat >/dev/null; printf 'profile-secret-words \033[31mred\033[0m\norrery-hook-receipt: {}\n' >&2; exit 1",
            "1".repeat(64)
        ))
        .await;
    assert_eq!(probe.detail, "exit 1");
    let written = js::stringify(&probe.diagnostics.to_json());
    assert!(!written.contains("profile-secret-words"));
    let expected = r#"{"outcome":"exit","shell":"/bin/sh","exitCode":1,"stderrBytes":"#;
    assert!(written.starts_with(expected), "{written}");
    assert!(written.contains(r#""receipt":"mismatched","elapsedMs":"#), "{written}");
    let missing = local(probe_codex_hook(ProbeCodexHook {
        shell: shell(&w.dir.at("orrery-no-such-shell")),
        ..w.probing("true")
    }))
    .await;
    assert_eq!(missing.detail, "the shell could not be started (ENOENT)");
    assert_eq!(missing.diagnostics.outcome, CodexProbeOutcome::SpawnError);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_probe_stops_when_the_sessions_signal_aborts_and_says_so() {
    let w = world();
    local(async {
        let probe = |signal| {
            probe_codex_hook(ProbeCodexHook {
                signal: Some(signal),
                ..w.probing("sleep 30")
            })
        };
        let started = Instant::now();
        let cancelled = probe(cancelled_after(Duration::from_millis(200), "session closed")).await;
        assert!(!cancelled.blocked);
        assert_eq!(cancelled.diagnostics.outcome, CodexProbeOutcome::Cancelled);
        assert_eq!(cancelled.detail, "the session was cancelled");
        assert!(started.elapsed() < Duration::from_secs(5));
        // The admission's deadline, given as the signal, reads as a timeout.
        let late = probe(AbortSignal::timeout(Duration::from_millis(200))).await;
        assert_eq!(late.diagnostics.outcome, CodexProbeOutcome::Timeout);
        assert_eq!(late.detail, "the admission deadline passed");
    })
    .await;
}

/// Start `command`, and wait until it is what it will be: for a moment after `exec`, the system knows of no
/// environment. Here it sleeps once it is.
#[cfg(target_os = "linux")]
async fn asleep(command: &mut Command) -> Child {
    let child = command.spawn().expect("a process");
    let stat = format!("/proc/{}/stat", child.id());
    while !std::fs::read_to_string(&stat).expect("it runs").contains(") S ") {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    child
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_environment_codex_runs_its_hooks_in_is_the_processs_own_read_from_the_system() {
    let given = [("PATH", "/usr/bin:/bin"), ("ONLY_HERE", "a=b=c"), ("EMPTY", "")];
    let mut child = asleep(Command::new("/bin/sleep").arg("10").env_clear().envs(given)).await;
    let env = codex_hook_environment(child.id()).await;
    child.kill().expect("killed");
    child.wait().expect("reaped");
    // No `codex-path` beside this program, so PATH is as it was.
    let expected: HookEnvironment = given
        .map(|(name, value)| (name.into(), value.into()))
        .into_iter()
        .collect();
    assert_eq!(env, Ok(expected));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn codexs_helper_programs_come_first_on_its_hooks_path() {
    // A copy of a program, in the place Codex's own binary has in its package.
    let dir = Dir::new();
    dir.mkdir("pkg/bin");
    let helpers = dir.mkdir("pkg/codex-path");
    let codex = dir.at("pkg/bin/codex");
    // `cp` writes it: a file that this process had open for writing could still be open in a child of another
    // test when it is run (ETXTBSY).
    let copied = Command::new("cp").args(["/bin/sleep", &codex]).status();
    assert!(copied.expect("cp").success());
    for (path, expected) in [
        (Some("/usr/bin"), format!("{helpers}:/usr/bin")),
        (None, helpers.clone()),
    ] {
        let mut command = Command::new(&codex);
        command.arg("10").env_clear();
        if let Some(path) = path {
            command.env("PATH", path);
        }
        let mut child = asleep(&mut command).await;
        let env = codex_hook_environment(child.id()).await;
        child.kill().expect("killed");
        child.wait().expect("reaped");
        assert_eq!(env.expect("an environment")["PATH"], expected);
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_environment_is_refused_not_guessed_when_it_cannot_be_read() {
    let refused = codex_hook_environment((1 << 22) + 12345).await.unwrap_err();
    assert!(refused.contains("cannot be read"), "{refused}");
}
