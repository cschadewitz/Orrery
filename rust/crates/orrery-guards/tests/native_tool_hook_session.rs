//! Orrery's pre-tool hook in one session (#704, #705, #1161): what it writes for the agent, which agents it
//! takes, what it holds them to before they are given work, and what it leaves behind. Every answer is
//! held to the TypeScript's by recorded sessions; the tests below them are those of
//! packages/agents/test/codex-app-server-hook-1161.test.ts, the session's part of
//! hook-telemetry-writer-1000.test.ts and the runtime attestation of claude-pre-tool-hook-704.test.ts.
//! The real agents are in `packages/cli/test/*-hook-acceptance-*.test.ts`.
#![cfg(target_os = "linux")]

mod common;

use std::cell::RefCell;
use std::future::pending;
use std::process::{Child, Command};
use std::rc::Rc;

use common::{Dir, Value, configured, json, local, read};
use orrery_base::{AbortController, AbortReason, ErrorCode, LocalBoxFuture, OrreryError};
use orrery_contracts::acp::Implementation;
use orrery_contracts::agents::{HookTelemetrySource as _, ProtectedPaths, SessionMetaContext};
use orrery_guards::claude_pre_tool_hook::claude_runtime_attestation_file;
use orrery_guards::codex_hook_list::CODEX_HOOK_KEY;
use orrery_guards::hook_telemetry::record_hook_telemetry;
use orrery_guards::native_tool_hook_session::*;
use orrery_guards::pre_tool_hook_program::PRE_TOOL_HOOK_ENTRY;
use orrery_js::json as js;
use orrery_js::regexp;
use orrery_model::AgentSpec;
use orrery_vectors::Answer;
use serde::Deserialize;

/// The program a session names as the daemon's own.
const RUNTIME: &str = env!("CARGO_BIN_EXE_pre-tool-hook-test-program");

type Answered<T> = LocalBoxFuture<'static, Result<T, String>>;

fn answer<T: Clone + 'static>(value: Result<T, String>) -> Answered<T> {
    Box::pin(async move { value })
}

fn options(dir: &Dir) -> NativeToolHookSessionOptions {
    NativeToolHookSessionOptions {
        agent_id: "codex".into(),
        permissions: configured(json!({ "rules": [] })),
        permission_files: vec![],
        workspace_cwd: dir.path().into(),
        additional_directories: vec![],
        protected_paths: Some(ProtectedPaths {
            no_access: vec![dir.at("orrery")],
            ..ProtectedPaths::default()
        }),
        memory_tools: vec![],
        peer_tools: vec![],
        context_dir: dir.at("orrery/hooks"),
        runtime: RUNTIME.into(),
        signal: None,
        codex_config: None,
        keep_tool_call_telemetry: false,
        checks: NativeToolHookChecks {
            platform: Some("linux".into()),
            arch: Some("x64".into()),
            ..NativeToolHookChecks::default()
        },
    }
}

fn refusal(error: &OrreryError) -> Value {
    let mut out = json!({ "code": error.code(), "message": error.message() });
    if let Some(details) = error.details() {
        out["details"] = json!(details);
    }
    out
}

/// One recorded session. `vectors/guards/native-tool-hook-session.rec.mjs` says what each part means.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Given {
    steps: Vec<String>,
    agent: Option<Implementation>,
    platform: Option<String>,
    arch: Option<String>,
    image: Option<Value>,
    process: Option<Value>,
    environment: Option<Value>,
    shell: Option<Value>,
    #[serde(default, deserialize_with = "given")]
    listed: Option<Value>,
    codex_config: Option<String>,
    report: Option<String>,
    pid: Option<u32>,
    end: Option<String>,
}

/// A `null` that was given, which is not the same as nothing.
fn given<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(value).map(Some)
}

/// Answers a check with what the case gives (or `otherwise`), or never, when the case then ends the
/// run or the session.
fn answers<T: Clone + 'static>(
    value: &Option<Value>,
    otherwise: Result<T, String>,
    read: fn(&Value) -> T,
    end: Rc<dyn Fn()>,
) -> Rc<dyn Fn() -> Answered<T>> {
    let never = *value == Some(json!("never"));
    let found = match value {
        Some(value) => match value["error"].as_str() {
            Some(error) => Err(error.to_owned()),
            None if never => otherwise,
            None => Ok(read(value)),
        },
        None => otherwise,
    };
    Rc::new(move || {
        if never {
            end();
            return Box::pin(pending());
        }
        answer(found.clone())
    })
}

async fn recorded(given: Given) -> Value {
    let dir = Dir::new();
    let (run, ended) = (AbortController::new(), AbortController::new());
    let end: Rc<dyn Fn()> = {
        let (run, ended, end) = (run.clone(), ended.clone(), given.end.clone());
        Rc::new(move || match end.as_deref() {
            Some("run") => run.abort(AbortReason::Default),
            Some("session") => ended.abort(AbortReason::Default),
            _ => {}
        })
    };
    let text = |value: &Value| value["sha256"].as_str().expect("a digest").to_owned();
    let image = answers(&given.image, Ok("0".repeat(64)), text, end.clone());
    let pid = |value: &Value| value["pid"].as_u64().expect("a pid") as u32;
    let process = answers(&given.process, Ok(77), pid, end.clone());
    let environment = |value: &Value| js::from_value(value.clone()).expect("an environment");
    let environment = answers(&given.environment, Ok(HookEnvironment::new()), environment, end.clone());
    let shell = match &given.shell {
        Some(shell) => Ok(HookShell {
            program: shell["program"].as_str().expect("a program").into(),
            args: js::from_value(shell["args"].clone()).expect("arguments"),
        }),
        None => Err("no shell here".to_owned()),
    };
    let session = NativeToolHookSession::new(NativeToolHookSessionOptions {
        agent_id: "an-agent".into(),
        protected_paths: None,
        context_dir: dir.at("hooks"),
        runtime: "/opt/orrery-daemon".into(),
        signal: Some(run.signal()),
        codex_config: given.codex_config.clone(),
        checks: NativeToolHookChecks {
            platform: Some(given.platform.clone().unwrap_or("linux".into())),
            arch: Some(given.arch.clone().unwrap_or("x64".into())),
            image_digest: Some(Rc::new(move |_, _| image())),
            codex_process: Some(Rc::new(move |_| process())),
            codex_shell: Some(Rc::new(move || shell.clone())),
            codex_environment: Some(Rc::new(move |_| environment())),
            codex_admission_deadline_ms: Some(if given.end.as_deref() == Some("deadline") {
                20
            } else {
                30_000
            }),
        },
        ..options(&dir)
    });

    // The command Codex was given, which its list names, and the context file of a Claude session.
    let command = Rc::new(RefCell::new(String::new()));
    let mut file = String::new();
    let mut seen = Vec::new();
    for step in &given.steps {
        let result = match step.as_str() {
            "prepare" => session.prepare().await.map(|env| {
                if let Some(config) = env.get("CODEX_CONFIG") {
                    let config = js::parse(config).expect("a config");
                    let hook = &config["hooks"]["PreToolUse"][0]["hooks"][0];
                    command.replace(hook["command"].as_str().expect("a command").to_owned());
                }
                json!(env.keys().collect::<Vec<_>>())
            }),
            "meta" => {
                let (listed, command, end) = (given.listed.clone(), command.clone(), end.clone());
                let context = SessionMetaContext {
                    agent_info: given.agent.clone(),
                    agent_pid: Some(42),
                    signal: ended.signal(),
                    ext: Rc::new(move |method, params| {
                        let answer = match &listed {
                            None => Ok(json!({ "hooks": [ours(&command.borrow())] })),
                            Some(Value::String(what)) if what == "refused" => {
                                Err(OrreryError::plain(format!("no {method} {}", js::stringify(&params))))
                            }
                            Some(Value::String(_)) => {
                                end();
                                return Box::pin(pending());
                            }
                            Some(listed) => Ok(listed.clone()),
                        };
                        Box::pin(async { answer })
                    }),
                };
                session.session_meta()(context).await.map(|meta| {
                    let meta = json!(meta);
                    let hook = &meta["claudeCode"]["options"]["settings"]["hooks"]["PreToolUse"][0]["hooks"][0];
                    file = hook["args"][1].as_str().unwrap_or_default().to_owned();
                    meta
                })
            }
            "report" => {
                let report = given.report.as_deref().expect("a report");
                std::fs::write(claude_runtime_attestation_file(&file), report).expect("reported");
                Ok(Value::Null)
            }
            "verify" => session.verify_runtime().await.map(|()| Value::Null),
            "appServer" => session.codex_app_server().map(|_| Value::Null),
            "admit" => match session.codex_app_server() {
                Ok(app) => (app.admit)(given.pid, Some(ended.signal())).await.map(|()| Value::Null),
                Err(error) => Err(error),
            },
            "cleanup" => session.cleanup().await.map(|()| Value::Null),
            _ => panic!("no step {step}"),
        };
        let status = match session.status() {
            NativeToolHookStatus::Pending => "pending",
            NativeToolHookStatus::Claude => "claude",
            NativeToolHookStatus::ClaudeVerified => "claude-verified",
            NativeToolHookStatus::Codex => "codex",
        };
        seen.push(match result {
            Ok(value) => json!({ "step": step, "value": value, "status": status }),
            Err(error) => json!({ "step": step, "error": refusal(&error), "status": status }),
        });
    }
    let text = js::stringify(&seen).replace(dir.path(), "@");
    let text = regexp!("[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", "g").replace(&text, "#");
    let text = regexp!(r#""elapsedMs":\d+"#, "g").replace(&text, r#""elapsedMs":0"#);
    js::parse(&text).expect("what was seen")
}

/// How Codex lists Orrery's hook when it is in force.
fn ours(command: &str) -> Value {
    json!({
        "key": CODEX_HOOK_KEY,
        "eventName": "preToolUse",
        "matcher": "*",
        "command": command,
        "enabled": true,
        "trustStatus": "trusted",
        "currentHash": "sha256:1",
    })
}

#[tokio::test(flavor = "current_thread")]
async fn a_session_goes_as_the_typescripts_does() {
    let vectors = orrery_vectors::load("guards/native-tool-hook-session.session");
    let mut seen = Vec::new();
    for case in vectors.cases() {
        seen.push(local(recorded(case.input())).await);
    }
    let mut seen = seen.into_iter();
    vectors.check(|_| Answer::json(&seen.next().expect("one for each case")));
}

#[test]
fn refuses_an_opted_in_agent_wherever_the_hook_is_not_installed_as_typescript_does() {
    orrery_vectors::load("guards/native-tool-hook-session.refusals").check(|case| {
        let mut agent = json!({
            "id": "an-agent", "type": "acp", "command": "agent", "args": [], "env": {}, "hostId": "local", "roles": [],
            "permissions": { "default": "ask", "rules": [] }, "mcpServers": [], "sessionMode": "per-step",
            "turnTimeoutMs": 1, "cancelGraceMs": 1,
        });
        if let Some(hook) = case.input::<Option<String>>() {
            agent["nativeToolHook"] = json!(hook);
        }
        let agent: AgentSpec = js::from_value(agent).expect("an agent");
        let refused = |at| native_tool_hook_refused(&agent, at).as_ref().map(refusal);
        Answer::json(&json!({
            "requested": native_tool_hook_requested(&agent),
            "notQualified": native_tool_hook_not_qualified(&agent).as_ref().map(refusal),
            "outsideFactory": refused(HooklessOpen::OutsideFactory),
            "remoteDelegation": refused(HooklessOpen::RemoteDelegation),
        }))
    });
}

#[test]
fn takes_exactly_the_agents_the_typescript_takes() {
    orrery_vectors::load("guards/native-tool-hook-session.verified").check(|_| {
        let listed = |names: &[&str], pairs: &[HookVerifiedPair], platforms: &[&str]| {
            let pairs = pairs.iter().map(|pair| {
                let images = pair
                    .images
                    .iter()
                    .map(|(target, digest)| ((*target).to_owned(), json!(digest)));
                let images: serde_json::Map<_, _> = images.collect();
                json!({ "adapter": pair.adapter, "runtime": pair.runtime, "images": images })
            });
            json!([names, pairs.collect::<Vec<_>>(), platforms])
        };
        Answer::json(&json!({
            "claude": listed(&CLAUDE_ADAPTER_NAMES, &CLAUDE_HOOK_VERIFIED_PAIRS, &CLAUDE_HOOK_VERIFIED_PLATFORMS),
            "codex": listed(&CODEX_ADAPTER_NAMES, &CODEX_HOOK_VERIFIED_PAIRS, &CODEX_HOOK_VERIFIED_PLATFORMS),
        }))
    });
}

/// The whole Codex admission, with Orrery's own program as the hook, on both routes.
#[tokio::test(flavor = "current_thread")]
async fn admits_a_codex_whose_hook_blocks_as_it_must() {
    let dir = Dir::new();
    let mut given = options(&dir);
    let pinned = CODEX_HOOK_VERIFIED_PAIRS[0].images[0].1.to_owned();
    given.checks.image_digest = Some(Rc::new(move |_, _| answer(Ok(pinned.clone()))));
    given.checks.codex_process = Some(Rc::new(|_| answer(Ok(77))));
    given.checks.codex_environment = Some(Rc::new(|_| answer(Ok(HookEnvironment::new()))));
    given.checks.codex_shell = Some(Rc::new(|| {
        Ok(HookShell {
            program: "/bin/sh".into(),
            args: vec!["-c".into()],
        })
    }));
    local(async {
        let adapter = NativeToolHookSession::new(given.clone());
        adapter.prepare().await.expect("prepared");
        let command = adapter.codex_app_server().expect("a hook").command;
        let context = SessionMetaContext {
            agent_info: Some(implementation(CODEX_ADAPTER_NAMES[0], "2.18.0")),
            agent_pid: Some(42),
            signal: AbortController::new().signal(),
            ext: Rc::new(move |method, params| {
                assert_eq!(method, "_codex/hooks/list");
                assert_eq!(params.len(), 1);
                let hooks = json!({ "hooks": [ours(&command)] });
                Box::pin(async { Ok(hooks) })
            }),
        };
        assert_eq!(adapter.session_meta()(context).await.expect("admitted"), None);
        assert_eq!(adapter.status(), NativeToolHookStatus::Codex);
        // Codex's runtime is attested by now.
        adapter.verify_runtime().await.expect("nothing left to verify");
        adapter.cleanup().await.expect("cleaned up");

        let own = NativeToolHookSession::new(given);
        own.prepare().await.expect("prepared");
        let app = own.codex_app_server().expect("a hook");
        (app.admit)(Some(4242), None).await.expect("admitted");
        assert_eq!(own.status(), NativeToolHookStatus::Codex);
        own.cleanup().await.expect("cleaned up");
    })
    .await;
    assert_eq!(names(&dir.at("orrery/hooks")), [""; 0]);
}

fn implementation(name: &str, version: &str) -> Implementation {
    js::from_value(json!({ "name": name, "version": version })).expect("an implementation")
}

fn names(dir: &str) -> Vec<String> {
    let entries = std::fs::read_dir(dir).expect("a directory");
    let name = |entry: std::io::Result<std::fs::DirEntry>| entry.expect("an entry").file_name().into_string();
    let mut names: Vec<_> = entries.map(|entry| name(entry).expect("text")).collect();
    names.sort();
    names
}

#[tokio::test(flavor = "current_thread")]
async fn writes_the_context_for_its_owner_alone_with_the_hook_program_read_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = Dir::new();
    let session = NativeToolHookSession::new(options(&dir));
    local(session.prepare()).await.expect("prepared");
    let hooks = dir.at("orrery/hooks");
    let [file] = <[String; 1]>::try_from(names(&hooks)).expect("one file");
    let mode = |path: &str| std::fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    let path = format!("{hooks}/{file}");
    assert_eq!((mode(&hooks), mode(&path)), (0o700, 0o600));
    let context = js::parse(&read(&path)).expect("a context");
    assert_eq!(context["protectedPaths"]["readOnly"], json!([RUNTIME]));
    assert_eq!(context["protectedPaths"]["noAccess"], json!([dir.at("orrery")]));
    assert_eq!(context["probeKey"].as_str().map(str::len), Some(64));
    let command = session.codex_app_server().expect("a hook").command;
    assert!(
        command.contains(PRE_TOOL_HOOK_ENTRY) && command.contains(&path),
        "{command}"
    );
    session.cleanup().await.expect("cleaned up");
    assert_eq!(names(&hooks), [""; 0]);
}

mod the_hook_for_a_codex_app_server_session {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn is_refused_before_the_context_is_written_and_on_a_platform_the_hook_is_not_verified_on() {
        let dir = Dir::new();
        let unprepared = NativeToolHookSession::new(options(&dir)).codex_app_server();
        let refused = unprepared.err().expect("refused");
        assert!(
            refused
                .message()
                .contains("the hook was not prepared before Codex started"),
            "{refused}"
        );
        let mut given = options(&dir);
        given.checks.platform = Some("darwin".into());
        let mac = NativeToolHookSession::new(given);
        mac.prepare().await.expect("prepared");
        let refused = mac.codex_app_server().err().expect("refused");
        let why = "Orrery has verified the hook with Codex only on linux, not darwin";
        assert!(refused.message().contains(why), "{refused}");
        mac.cleanup().await.expect("cleaned up");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn names_the_same_command_its_flags_install_and_admits_against_the_pid_it_is_given() {
        let dir = Dir::new();
        let asked = Rc::new(RefCell::new(Vec::new()));
        let mut given = options(&dir);
        let asking = asked.clone();
        given.checks.codex_environment = Some(Rc::new(move |pid| {
            asking.borrow_mut().push(pid);
            answer(Err("its environment cannot be read".into()))
        }));
        let hook = NativeToolHookSession::new(given);
        hook.prepare().await.expect("prepared");
        let app = hook.codex_app_server().expect("a hook");
        assert!(app.session_flags[1].contains(&js::quote(&app.command)));
        let refused = local((app.admit)(Some(4242), None)).await.expect_err("refused");
        assert_eq!(*refused.code(), ErrorCode::NotSupported);
        assert!(
            refused.message().contains("its environment cannot be read"),
            "{refused}"
        );
        assert_eq!(*asked.borrow(), [4242]);
        let refused = local((app.admit)(None, None)).await.expect_err("refused");
        let why = "does not know the Codex app-server's process id";
        assert!(refused.message().contains(why), "{refused}");
        assert_eq!(hook.status(), NativeToolHookStatus::Pending);
        hook.cleanup().await.expect("cleaned up");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stops_its_admission_when_the_session_is_cancelled() {
        let dir = Dir::new();
        let mut given = options(&dir);
        given.checks.codex_environment = Some(Rc::new(|_| Box::pin(pending())));
        let hook = NativeToolHookSession::new(given);
        hook.prepare().await.expect("prepared");
        let cancelled = AbortController::new();
        let app = hook.codex_app_server().expect("a hook");
        let refused = local(async {
            let admitted = (app.admit)(Some(4242), Some(cancelled.signal()));
            cancelled.abort(AbortReason::Default);
            admitted.await.expect_err("refused")
        })
        .await;
        let why = "the session ended before Orrery's startup checks of the hook finished";
        assert!(refused.message().contains(why), "{refused}");
        hook.cleanup().await.expect("cleaned up");
    }
}

mod the_sessions_spool {
    use super::*;

    fn session(dir: &Dir, keep: bool) -> NativeToolHookSession {
        NativeToolHookSession::new(NativeToolHookSessionOptions {
            keep_tool_call_telemetry: keep,
            ..options(dir)
        })
    }

    fn context(hooks: &str) -> Value {
        let file = names(hooks).into_iter().find(|name| name.ends_with(".json"));
        js::parse(&read(&format!("{hooks}/{}", file.expect("a context")))).expect("JSON")
    }

    #[tokio::test(flavor = "current_thread")]
    async fn is_made_beside_the_context_only_when_the_agent_keeps_telemetry_and_read_last_at_cleanup() {
        let dir = Dir::new();
        let hooks = dir.at("orrery/hooks");
        local(async {
            let off = session(&dir, false);
            off.prepare().await.expect("prepared");
            assert!(off.telemetry().is_none());
            assert_eq!(context(&hooks).get("telemetry"), None);
            off.cleanup().await.expect("cleaned up");

            let kept = session(&dir, true);
            kept.prepare().await.expect("prepared");
            let own = kept.telemetry().expect("a spool");
            assert_eq!(context(&hooks)["telemetry"], js::to_value(own.target()));
            let lines = Rc::new(RefCell::new(Vec::new()));
            let got = lines.clone();
            own.attach(Rc::new(move |some| {
                got.borrow_mut().extend(some);
                Box::pin(async { Ok(()) })
            }));
            // The hook's last line, written after the engine's last drain.
            let line = json!({
                "v": 1, "at": "2026-11-23T10:00:00.000Z", "tool": "Bash", "decision": "allow", "latencyMs": 1,
            });
            record_hook_telemetry(own.target(), &line);
            kept.cleanup().await.expect("cleaned up");
            assert_eq!(lines.borrow().len(), 1);
        })
        .await;
        assert_eq!(names(&hooks), [""; 0]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn is_not_made_outside_orrerys_agent_denied_paths() {
        let dir = Dir::new();
        let session = NativeToolHookSession::new(NativeToolHookSessionOptions {
            keep_tool_call_telemetry: true,
            protected_paths: Some(ProtectedPaths::default()),
            ..options(&dir)
        });
        let refused = local(session.prepare()).await.expect_err("refused");
        assert_eq!(*refused.code(), ErrorCode::ConfigInvalid);
        session.cleanup().await.expect("cleaned up");
    }
}

mod attesting_the_runtime_on_orrerys_own_evidence {
    use super::*;

    /// A program that runs until the test is over.
    struct Running(Child);

    impl Running {
        fn sleep() -> Self {
            Running(Command::new("sleep").arg("30").spawn().expect("sleep"))
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.0.kill().expect("killed");
            self.0.wait().expect("reaped");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn hashes_the_image_a_process_under_the_agent_really_runs() {
        let child = Running::sleep();
        let pid = child.0.id();
        let image = std::fs::read_link(format!("/proc/{pid}/exe")).expect("its image");
        let image = orrery_sys::crypto::sha256_hex(std::fs::read(image).expect("its bytes"));
        assert_eq!(process_image_digest(pid, Some(std::process::id())).await, Ok(image));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn refuses_a_process_that_is_not_under_the_agent_or_the_agent_itself() {
        let child = Running::sleep();
        let (pid, own) = (child.0.id(), std::process::id());
        // The agent here is another process: this test's child is not under it.
        let refused = process_image_digest(pid, Some(pid + 100_000))
            .await
            .expect_err("refused");
        assert!(refused.contains("not running under the agent"), "{refused}");
        for (pid, agent) in [(own, Some(own)), (1, Some(own)), (pid, None)] {
            process_image_digest(pid, agent).await.expect_err("refused");
        }
    }
}

/// Set for the process that may write no file.
const NO_ROOM: &str = "ORRERY_TEST_NO_ROOM_IN";

/// The disk fills up while the context is written: `writeFile` has made the file by then.
#[tokio::test]
async fn a_context_that_could_not_be_written_whole_is_removed_with_the_session() {
    if let Ok(room) = std::env::var(NO_ROOM) {
        let session = NativeToolHookSession::new(NativeToolHookSessionOptions {
            context_dir: format!("{room}/hooks"),
            ..options(&Dir::new())
        });
        let error = local(async move {
            let error = session.prepare().await.unwrap_err();
            assert_eq!(std::fs::read_dir(format!("{room}/hooks")).unwrap().count(), 1);
            session.cleanup().await.unwrap();
            error
        });
        assert!(error.await.is_errno("EFBIG"));
        return;
    }
    let dir = Dir::new();
    // Writing past the limit is an error only where the signal for it is ignored. The output is a pipe,
    // for no file takes any.
    let output = Command::new("bash")
        .args(["-c", r#"trap '' XFSZ; ulimit -f 0; exec "$0" "$@""#])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_context_that_could_not_be_written_whole_is_removed_with_the_session",
        ])
        .env(NO_ROOM, dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(std::fs::read_dir(dir.at("hooks")).unwrap().count(), 0);
}
