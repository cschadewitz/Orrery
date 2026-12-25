//! The driver's launch boundary (#1118): the person's own `claude`, their own login, and no
//! credential Orrery did not get from the agent's config. From
//! packages/agents/test/claude-sdk-launch-1118.test.ts.
//!
//! Every `claude` here is a small shell script standing in for the CLI, so no account is needed.

use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_acp::open_acp_session;
use orrery_base::{AbortController, ErrorCode, OrreryError, json};
use orrery_claude::launch::*;
use orrery_contracts::agents::{AgentSpec, OpenSessionOptions};
use orrery_hosts::LocalHost;
use orrery_js::string::from_units;
use orrery_model::AGENT_SPEC_SCHEMA;
use orrery_testkit::until;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::stand::failure;
use crate::support::{TempDir, agent, alive, env, run};

const LOGGED_IN: &str = r#"echo '{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}'; exit 0"#;
const SIGNED_IN: &str = r#"echo '{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}'"#;

/// A stand-in `claude` that answers `--version` and `auth status --json` from a script body.
fn fake_claude(dir: &TempDir, relative: &str, auth_status: &str, extra: &str) -> String {
    dir.script(
        relative,
        &format!(
            r#"{extra}
if [ "$1" = "--version" ]; then echo "2.1.357 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then
{auth_status}
fi
exit 9"#
        ),
    )
}

struct Preflight {
    base_env: Env,
    orrery_env: Env,
    timeout_ms: i64,
    signal: Option<orrery_base::AbortSignal>,
}

impl Default for Preflight {
    fn default() -> Self {
        Preflight {
            base_env: Env::new(),
            orrery_env: Env::new(),
            timeout_ms: 5_000,
            signal: None,
        }
    }
}

async fn preflight(dir: &TempDir, command: &str, with: Preflight) -> Result<ClaudeSdkPreflight, OrreryError> {
    let agent = agent(json!({ "command": command }));
    claude_sdk_preflight(ClaudeSdkPreflightOptions {
        base_env: with.base_env,
        orrery_env: with.orrery_env,
        timeout_ms: with.timeout_ms,
        signal: with.signal,
        ..ClaudeSdkPreflightOptions::new(&agent, dir.path())
    })
    .await
}

#[track_caller]
fn says(error: &OrreryError, text: &str) {
    assert!(
        error.message().contains(text),
        "{:?} does not say {text:?}",
        error.message()
    );
}

#[test]
fn takes_the_sdk_driver_without_a_command_and_leaves_the_acp_route_as_it_was() {
    let read = |spec| {
        let parsed = AGENT_SPEC_SCHEMA.safe_parse(&spec).unwrap();
        orrery_js::json::from_value::<AgentSpec>(parsed).unwrap()
    };
    let sdk = read(json!({ "id": "claude-sdk", "driver": "claude-agent-sdk" }));
    assert_eq!(sdk.command, "");
    assert!(claude_sdk_requested(&sdk));
    let acp = read(json!({ "id": "x", "command": "claude-agent-acp" }));
    assert_eq!(acp.driver, None);
    assert!(!claude_sdk_requested(&acp));
    assert!(!AGENT_SPEC_SCHEMA.accepts(&json!({ "id": "x" })));
}

/// `nativeToolHook` since #1123.
#[test]
fn refuses_args_the_codex_gate_and_orrery_daemon_with_the_sdk_driver_and_takes_native_tool_hook() {
    let issues = |extra: Value| -> Vec<String> {
        let mut spec = json!({ "id": "c", "driver": "claude-agent-sdk" });
        spec.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let refused = AGENT_SPEC_SCHEMA.safe_parse(&spec).err();
        let issues = refused.map(|refused| refused.issues).unwrap_or_default();
        let at = |path: Vec<_>| path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".");
        issues.into_iter().map(|issue| at(issue.path)).collect()
    };
    for (extra, at) in [
        (json!({ "args": ["--dangerously-skip-permissions"] }), "args"),
        (json!({ "codexExecGate": "experimental" }), "codexExecGate"),
        (
            json!({ "type": "orrery-daemon", "profile": "p", "workflow": "w" }),
            "driver",
        ),
    ] {
        let found = issues(extra);
        assert!(found.iter().any(|path| path == at), "{at}: {found:?}");
    }
    // `on` is refused when the session opens.
    for hook in ["off", "experimental", "on"] {
        assert_eq!(issues(json!({ "nativeToolHook": hook })), [""; 0]);
    }
}

#[test]
fn only_an_acp_agent_with_the_driver_is_on_this_route() {
    assert!(claude_sdk_requested(&agent(json!({}))));
    assert!(!claude_sdk_requested(&agent(json!({ "driver": null }))));
    assert!(!claude_sdk_requested(&agent(json!({ "type": "orrery-daemon" }))));
}

#[test]
fn takes_no_claude_or_anthropic_variable_from_the_daemon_or_from_orrery() {
    let base = env([
        ("PATH", "/usr/bin"),
        ("HOME", "/home/x"),
        ("CLAUDE_CONFIG_DIR", "/home/x/.claude-work"),
        ("ANTHROPIC_API_KEY", "daemon-key"),
        ("ANTHROPIC_AUTH_TOKEN", "daemon-token"),
        ("ANTHROPIC_BASE_URL", "https://proxy.example"),
        ("CLAUDE_CODE_OAUTH_TOKEN", "daemon-oauth"),
        ("CLAUDE_CODE_USE_BEDROCK", "1"),
        ("AWS_BEARER_TOKEN_BEDROCK", "bedrock"),
        ("CLAUDECODE", "1"),
        ("CLAUDE_SESSION_INGRESS_TOKEN_FILE", "/run/token"),
        // Claude overrides that change what it runs or loads (#1126).
        ("CLAUDE_ENV_FILE", "/tmp/env.sh"),
        ("CLAUDE_EFFORT", "max"),
        ("claude_after_last_compact", "1"),
    ]);
    let orrery = env([("CLAUDE_CODE_OAUTH_TOKEN", "orrery-must-not"), ("ORRERY_X", "1")]);
    let agent = agent(json!({ "env": { "ANTHROPIC_API_KEY": "from-agent-config", "FOO": "bar" } }));
    assert_eq!(
        claude_sdk_environment(&agent, &base, &orrery, &ClaudeSdkDeliveredSecrets::default(), "linux").unwrap(),
        env([
            ("PATH", "/usr/bin"),
            ("HOME", "/home/x"),
            ("CLAUDE_CONFIG_DIR", "/home/x/.claude-work"),
            ("ORRERY_X", "1"),
            ("ANTHROPIC_API_KEY", "from-agent-config"),
            ("FOO", "bar"),
        ])
    );
}

#[test]
fn names_the_credential_variables_and_keeps_the_config_dir_that_chooses_the_login() {
    for name in [
        "ANTHROPIC_API_KEY",
        "anthropic_auth_token",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_ENV_FILE",
        "CLAUDE_PID",
    ] {
        assert!(is_claude_credential_variable(name), "{name}");
    }
    for name in ["CLAUDE_CONFIG_DIR", "PATH", "HOME", "AWS_PROFILE"] {
        assert!(!is_claude_credential_variable(name), "{name}");
    }
}

#[test]
fn fills_a_secret_reference_only_from_what_was_delivered_and_withholds_its_source() {
    let with_secret = agent(json!({ "env": { "ANTHROPIC_API_KEY": { "secret": "k" }, "FOO": "bar" } }));
    let none = Env::new();
    let error = claude_sdk_environment(
        &with_secret,
        &none,
        &none,
        &ClaudeSdkDeliveredSecrets::default(),
        "linux",
    )
    .unwrap_err();
    says(
        &error,
        "takes ANTHROPIC_API_KEY from a secret reference that was not delivered to this session",
    );
    assert!(error.is(ErrorCode::Internal));
    let delivered = ClaudeSdkDeliveredSecrets {
        env: env([("ANTHROPIC_API_KEY", "the-value")]),
        withheld: vec!["ORRERY_KEY_SOURCE".to_owned()],
    };
    let base = env([
        ("PATH", "/usr/bin"),
        ("ORRERY_KEY_SOURCE", "the-value"),
        ("ANTHROPIC_API_KEY", "daemon-key"),
    ]);
    assert_eq!(
        claude_sdk_environment(&with_secret, &base, &env([("FOO", "from-orrery")]), &delivered, "linux").unwrap(),
        env([("PATH", "/usr/bin"), ("FOO", "bar"), ("ANTHROPIC_API_KEY", "the-value")])
    );
}

/// #1308 review.
#[test]
fn withholds_a_secrets_source_from_what_orrery_adds_and_keeps_what_the_agent_sets() {
    let agent = agent(json!({ "env": { "TOKEN": { "secret": "t" }, "EXPLICIT_SOURCE": "agent-set" } }));
    let orrery = env([
        ("ORRERY_SOURCE", "orrery-added"),
        ("orrery_source_lower", "orrery-added"),
        ("EXPLICIT_SOURCE", "orrery-added"),
        ("ORRERY_OK", "1"),
    ]);
    let delivered = ClaudeSdkDeliveredSecrets {
        env: env([("TOKEN", "delivered")]),
        withheld: ["ORRERY_SOURCE", "ORRERY_SOURCE_LOWER", "EXPLICIT_SOURCE"]
            .map(str::to_owned)
            .to_vec(),
    };
    assert_eq!(
        claude_sdk_environment(&agent, &env([("PATH", "/usr/bin")]), &orrery, &delivered, "linux").unwrap(),
        env([
            ("PATH", "/usr/bin"),
            ("ORRERY_OK", "1"),
            ("EXPLICIT_SOURCE", "agent-set"),
            ("TOKEN", "delivered"),
        ])
    );
}

#[test]
fn finds_claude_on_path_by_real_path_when_command_is_left_out() {
    run(async {
        let dir = TempDir::new();
        let bin = fake_claude(&dir, "bin/claude", LOGGED_IN, "");
        let path = format!("relative:{}", dir.join("bin"));
        let found = resolve_claude_executable(&agent(json!({})), &env([("PATH", &path)]), dir.path(), "linux").await;
        assert_eq!(found.unwrap(), bin);
    });
}

#[test]
fn refuses_the_sdks_bundled_cli_even_through_a_symlink() {
    run(async {
        let dir = TempDir::new();
        let bundled = fake_claude(
            &dir,
            "node_modules/@anthropic-ai/claude-agent-sdk-linux-x64/claude",
            LOGGED_IN,
            "",
        );
        let link = dir.join("claude-link");
        std::os::unix::fs::symlink(bundled, &link).unwrap();
        let error = resolve_claude_executable(&agent(json!({ "command": link })), &Env::new(), dir.path(), "linux")
            .await
            .unwrap_err();
        says(&error, "bundled CLI");
    });
}

#[test]
fn says_to_install_claude_code_when_nothing_runs() {
    run(async {
        let dir = TempDir::new();
        let nowhere = dir.join("nowhere");
        let error = resolve_claude_executable(&agent(json!({})), &env([("PATH", &nowhere)]), dir.path(), "linux")
            .await
            .unwrap_err();
        says(&error, "claude is not an executable on PATH");
        says(&error, "`claude auth login`");
        let not_exec = dir.write("not-exec", "#!/bin/sh\n");
        let error = resolve_claude_executable(&agent(json!({ "command": not_exec })), &Env::new(), dir.path(), "linux")
            .await
            .unwrap_err();
        says(&error, "not an executable file");
    });
}

#[test]
fn passes_a_signed_in_claude_and_never_opens_the_credentials_file() {
    run(async {
        let dir = TempDir::new();
        let config = dir.join("claude-config");
        std::fs::create_dir(&config).unwrap();
        // Opening a FIFO for reading blocks until a writer comes: if anything in the preflight
        // opened Claude's credentials, this test would time out instead of passing.
        let fifo = format!("{config}/.credentials.json");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let env_log = dir.join("env.log");
        let bin = fake_claude(&dir, "bin/claude", LOGGED_IN, &format!("env > \"{env_log}\""));
        let result = preflight(
            &dir,
            &bin,
            Preflight {
                base_env: env([
                    ("PATH", "/usr/bin:/bin"),
                    ("CLAUDE_CONFIG_DIR", &config),
                    ("ANTHROPIC_API_KEY", "daemon-key"),
                ]),
                orrery_env: env([("ANTHROPIC_AUTH_TOKEN", "orrery-token")]),
                ..Preflight::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(result.executable, bin);
        assert_eq!(
            result.probe,
            ClaudeProbe {
                version: "2.1.357".to_owned(),
                auth_method: "oauth_token".to_owned(),
                api_provider: "firstParty".to_owned(),
            }
        );
        let seen = std::fs::read_to_string(env_log).unwrap();
        assert!(seen.contains(&format!("CLAUDE_CONFIG_DIR={config}")));
        for line in seen.lines() {
            assert!(
                !line.starts_with("ANTHROPIC_") && !line.starts_with("CLAUDE_CODE_"),
                "{line}"
            );
        }
    });
}

#[test]
fn fails_an_unauthenticated_claude_with_the_login_guidance() {
    run(async {
        let dir = TempDir::new();
        let bin = fake_claude(&dir, "claude", r#"echo '{"loggedIn":false}'; exit 1"#, "");
        let error = preflight(&dir, &bin, Preflight::default()).await.unwrap_err();
        says(&error, "not signed in on this machine. Run `claude auth login` here");
        assert_eq!(error.detail("reason"), Some(&json!("claude-not-logged-in")));
    });
}

#[test]
fn never_takes_signed_in_from_a_probe_that_failed_hung_or_answered_something_else() {
    run(async {
        let dir = TempDir::new();
        let cases = [
            ("hang-only", "exec sleep 30".to_owned(), "did not answer in time"),
            (
                "prose",
                "echo \"Logged in\"; exit 0".to_owned(),
                "gave no answer Orrery can read",
            ),
            (
                "nonzero",
                format!("{SIGNED_IN}; exit 3"),
                "said signed in but exited with 3",
            ),
            ("hang", format!("{SIGNED_IN}; exec sleep 30"), "did not answer in time"),
            ("signal", format!("{SIGNED_IN}; kill -9 $$"), "was ended by SIGKILL"),
            (
                "flood",
                format!("{SIGNED_IN}; yes x | head -c 200000"),
                "printed more than Orrery reads",
            ),
        ];
        for (name, body, message) in cases {
            let bin = fake_claude(&dir, name, &body, "");
            let started = Instant::now();
            let with = Preflight {
                timeout_ms: 1_000,
                ..Preflight::default()
            };
            let error = preflight(&dir, &bin, with).await.unwrap_err();
            says(&error, message);
            assert_eq!(error.detail("reason"), None, "{name}");
            assert!(started.elapsed() < Duration::from_secs(10), "{name}");
        }
        let cancelled = fake_claude(&dir, "cancelled", &format!("{SIGNED_IN}; exec sleep 30"), "");
        let controller = AbortController::new();
        let signal = controller.signal();
        orrery_base::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            controller.abort_default();
        });
        let with = Preflight {
            signal: Some(signal),
            ..Preflight::default()
        };
        says(&preflight(&dir, &cancelled, with).await.unwrap_err(), "was cancelled");
    });
}

#[test]
fn settles_a_killed_probe_in_bounded_time_even_when_a_descendant_holds_its_output_open() {
    run(async {
        let dir = TempDir::new();
        let pid_file = dir.join("descendant.pid");
        // The descendant inherits standard output, so the pipe stays open after the probe dies.
        let holder = fake_claude(
            &dir,
            "holder",
            &format!("{SIGNED_IN}; sleep 30 & echo $! > \"{pid_file}\"; exec sleep 30"),
            "",
        );
        for cancel in [false, true] {
            let controller = AbortController::new();
            let signal = controller.signal();
            if cancel {
                orrery_base::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    controller.abort_default();
                });
            }
            let started = Instant::now();
            let with = Preflight {
                timeout_ms: if cancel { 20_000 } else { 300 },
                signal: Some(signal),
                ..Preflight::default()
            };
            let error = preflight(&dir, &holder, with).await.unwrap_err();
            says(
                &error,
                if cancel {
                    "was cancelled"
                } else {
                    "did not answer in time"
                },
            );
            assert!(started.elapsed() < Duration::from_secs(5));
            // The probe's own process group was killed, the descendant with it.
            let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
            let gone = tokio::time::timeout(Duration::from_secs(3), until(|| !alive(pid)));
            assert!(gone.await.is_ok(), "the descendant outlived the probe");
        }
    });
}

#[test]
fn spawns_nothing_for_an_already_cancelled_signal() {
    run(async {
        let dir = TempDir::new();
        let marker = dir.join("started");
        let bin = fake_claude(&dir, "claude", LOGGED_IN, &format!("touch \"{marker}\""));
        let controller = AbortController::new();
        controller.abort_default();
        let with = Preflight {
            signal: Some(controller.signal()),
            ..Preflight::default()
        };
        says(
            &preflight(&dir, &bin, with).await.unwrap_err(),
            "--version was cancelled",
        );
        assert!(!std::path::Path::new(&marker).exists());
    });
}

#[test]
fn requires_version_to_exit_0_and_a_program_that_starts() {
    run(async {
        let dir = TempDir::new();
        let bin = fake_claude(
            &dir,
            "claude",
            LOGGED_IN,
            r#"if [ "$1" = "--version" ]; then echo "2.1.357 (Claude Code)"; exit 1; fi"#,
        );
        let error = preflight(&dir, &bin, Preflight::default()).await.unwrap_err();
        says(
            &error,
            "--version exited with 1; it is not a Claude Code Orrery can run.",
        );
        let broken = dir.join("broken");
        orrery_testkit::write_program(&broken, "#!/nowhere/interpreter\n");
        let error = preflight(&dir, &broken, Preflight::default()).await.unwrap_err();
        says(&error, "--version could not start (ENOENT)");
        assert_eq!(error.detail("spawnError"), Some(&json!("ENOENT")));
        assert_eq!(error.detail("exitCode"), Some(&json!(null)));
    });
}

#[test]
fn keeps_none_of_the_clis_own_text_in_an_error_or_the_result() {
    run(async {
        const SENTINEL: &str = "SENTINEL-7f3a-do-not-disclose";
        let dir = TempDir::new();
        let all = |error: &OrreryError| format!("{}{:?}", error.message(), error.details());
        let noisy = fake_claude(
            &dir,
            "noisy",
            &format!("echo \"{SENTINEL} diagnostic\" >&2; echo \"{SENTINEL} not json\"; exit 2"),
            &format!(
                "if [ \"$1\" = \"--version\" ]; then echo \"2.1.357 (Claude Code) {SENTINEL}\"; echo \"{SENTINEL}\" >&2; \
                 exit 0; fi"
            ),
        );
        let error = preflight(&dir, &noisy, Preflight::default()).await.unwrap_err();
        assert!(!all(&error).contains(SENTINEL));
        assert_eq!(error.detail("exitCode"), Some(&json!(2)));

        let odd = fake_claude(
            &dir,
            "odd",
            &format!(r#"echo '{{"loggedIn":true,"authMethod":"{SENTINEL} x","apiProvider":"firstParty"}}'; exit 0"#),
            &format!("if [ \"$1\" = \"--version\" ]; then echo \"2.1.357 (Claude Code) {SENTINEL}\"; exit 0; fi"),
        );
        let ok = preflight(&dir, &odd, Preflight::default()).await.unwrap();
        let probe = ClaudeProbe {
            version: "2.1.357".to_owned(),
            auth_method: "unknown".to_owned(),
            api_provider: "firstParty".to_owned(),
        };
        assert_eq!(ok.probe, probe);
        assert!(!format!("{ok:?}").contains(SENTINEL));

        let no_version = fake_claude(
            &dir,
            "noversion",
            LOGGED_IN,
            &format!("if [ \"$1\" = \"--version\" ]; then echo \"{SENTINEL}\"; exit 0; fi"),
        );
        let error = preflight(&dir, &no_version, Preflight::default()).await.unwrap_err();
        says(&error, "printed no Claude Code version");
        assert!(!all(&error).contains(SENTINEL));
    });
}

#[test]
fn reads_only_a_json_object_with_a_boolean_logged_in() {
    for text in ["{\"loggedIn\":true}", " {\"loggedIn\":true}\n"] {
        let answer = parse_auth_status(text).map(Value::Object);
        assert_eq!(answer, Some(json!({ "loggedIn": true })), "{text:?}");
    }
    for text in ["{\"loggedIn\":\"yes\"}", "[true]", "", "{nope", "true"] {
        assert!(parse_auth_status(text).is_none(), "{text}");
    }
}

#[test]
fn never_opens_an_agent_on_this_route_over_acp() {
    run(async {
        let dir = TempDir::new();
        let agent = agent(json!({ "command": "/bin/true" }));
        let host = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
        let opened = open_acp_session(OpenSessionOptions::new(Rc::new(host), agent, dir.path())).await;
        says(&failure(opened), "not ACP");
    });
}

#[test]
fn writes_a_programs_input_and_closes_it() {
    run(async {
        let dir = TempDir::new();
        let result = run_bounded(
            "/bin/cat",
            &[] as &[&str],
            RunBounded {
                cwd: dir.path().to_owned(),
                timeout_ms: 5_000,
                input: Some("héllo".to_owned()),
                ..RunBounded::default()
            },
        )
        .await;
        assert!(result.completed());
        assert_eq!(result.stdout, "héllo");
    });
}

#[test]
fn gives_a_program_half_a_pair_as_node_writes_it() {
    run(async {
        let half = from_units(&[0xD800]);
        let options = RunBounded {
            cwd: "/".to_owned(),
            env: env([("HALF", &half)]),
            timeout_ms: 5_000,
            ..RunBounded::default()
        };
        let result = run_bounded("/bin/sh", &["-c", r#"printf '%s' "$1|$HALF""#, "sh", &half], options).await;
        assert_eq!(result.stdout, "\u{FFFD}|\u{FFFD}");
    });
}
