//! `hook-runner-1935.test.ts`: the command hook runner (#1935, #2073) against real processes: every
//! exit path of the contract (docs/hooks.md "The `command` handler's contract"), the payload reaching
//! the program only on stdin, the allow-listed environment, the scratch directory, the end of
//! everything a hook started at the timeout and the concurrency limit. Nothing here waits on a clock
//! except the hook timeouts under test.
//!
//! Every case runs in this host's route. Where it has none, every case that would start a process
//! checks the refusal instead ([`Bench::run`]).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::{AbortController, AbortReason, ErrorCode, Json, Signal, json};
use orrery_core::features::only_features;
use orrery_hooks::hook_runner::{
    HOOK_INHERITED_ENV, HOOK_INHERITED_ENV_WINDOWS, HookCommandFailure as Failure, HookCommandOutcome as Outcome,
    HookCommandRequest, HookCommandRun, HookCompletion, HookRunnerOptions, HookSecrets, PinnedHookProgram,
    run_hook_command,
};
use orrery_model::HookEventName as Event;
use orrery_model::hooks::{EnvValue, HookDecisionValue as Decision, HookOnFailure, HookShell};
use orrery_testkit::local;
use serde::Deserialize;

use crate::support::{
    Bench, DELIVERY_ID, Where, envelope_bytes, envelope_for, fixture, node, node_hook, pinned, slots,
};

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    outcome: Outcome,
    decision: Decision,
    reason: Option<&'static str>,
    context: Option<&'static str>,
    failure: Option<Failure>,
    exit_code: Option<i32>,
    signal: Option<&'static str>,
}

const OK: Seen = Seen {
    outcome: Outcome::Ok,
    decision: Decision::Continue,
    reason: None,
    context: None,
    failure: None,
    exit_code: Some(0),
    signal: None,
};

const fn failed(decision: Decision, failure: Failure, exit_code: Option<i32>) -> Seen {
    Seen {
        outcome: Outcome::Failed,
        decision,
        failure: Some(failure),
        exit_code,
        ..OK
    }
}

const fn blocked(decision: Decision, reason: Option<&'static str>, exit_code: i32) -> Seen {
    Seen {
        outcome: Outcome::Blocked,
        decision,
        reason,
        exit_code: Some(exit_code),
        ..OK
    }
}

/// Run the fixture with `args` for `event`: it is `expected`, and its scratch directory is gone.
fn exits(event: Event, args: &[&str], expected: Seen) {
    local(async {
        let bench = Bench::new().await;
        let Some(result) = bench.run(node_hook(event, args).await).await else {
            return;
        };
        let seen = (
            result.outcome,
            result.decision,
            result.reason.as_deref(),
            result.context.as_deref(),
            result.failure,
            result.exit_code,
            result.signal.map(Signal::as_str),
        );
        let expected = (
            expected.outcome,
            expected.decision,
            expected.reason,
            expected.context,
            expected.failure,
            expected.exit_code,
            expected.signal,
        );
        assert_eq!(seen, expected, "{result:?}");
        assert_eq!(result.completion, bench.ended());
        assert!(result.scratch_removed);
    });
}

mod every_exit_path {
    use super::*;

    #[test]
    fn code_0_empty() {
        exits(Event::ToolPre, &["empty"], OK);
    }

    #[test]
    fn code_0_one_decision_object() {
        exits(
            Event::ToolPre,
            &["print", r#"{"decision":"ask","reason":"check it"}"#],
            blocked(Decision::Ask, Some("check it"), 0),
        );
    }

    #[test]
    fn code_0_a_decision_with_context() {
        let expected = Seen {
            context: Some("more"),
            ..OK
        };
        exits(Event::PromptPre, &["print", r#"{"context":"more"}"#], expected);
    }

    #[test]
    fn code_0_text() {
        exits(
            Event::ToolPre,
            &["print", "hello"],
            failed(Decision::Deny, Failure::StdoutInvalid, Some(0)),
        );
    }

    #[test]
    fn code_0_two_objects() {
        exits(
            Event::ToolPre,
            &["print", "{}{}"],
            failed(Decision::Deny, Failure::StdoutInvalid, Some(0)),
        );
    }

    #[test]
    fn code_0_allow_which_no_event_takes() {
        exits(
            Event::ToolPre,
            &["print", r#"{"decision":"allow"}"#],
            failed(Decision::Deny, Failure::DecisionInvalid, Some(0)),
        );
    }

    #[test]
    fn code_0_a_field_another_event_takes() {
        exits(
            Event::ToolPre,
            &["print", r#"{"note":"x"}"#],
            failed(Decision::Deny, Failure::DecisionInvalid, Some(0)),
        );
    }

    #[test]
    fn code_2_with_stderr() {
        exits(
            Event::StepCompleting,
            &["exit", "2", "no tests"],
            blocked(Decision::Fail, Some("no tests"), 2),
        );
    }

    #[test]
    fn code_2_without_stderr() {
        exits(Event::RunAdmit, &["exit", "2"], blocked(Decision::Block, None, 2));
    }

    #[test]
    fn code_2_on_an_observe_event() {
        exits(
            Event::RunFinished,
            &["exit", "2", "x"],
            failed(Decision::Continue, Failure::ExitCode, Some(2)),
        );
    }

    #[test]
    fn code_1() {
        exits(
            Event::ToolPre,
            &["exit", "1"],
            failed(Decision::Deny, Failure::ExitCode, Some(1)),
        );
    }

    /// Fixed: the ask goes on unchanged.
    #[test]
    fn code_1_at_permission_request() {
        exits(
            Event::PermissionRequest,
            &["exit", "1"],
            failed(Decision::Continue, Failure::ExitCode, Some(1)),
        );
    }

    /// Closed: hold.
    #[test]
    fn code_1_at_memory_admitting() {
        exits(
            Event::MemoryAdmitting,
            &["exit", "1"],
            failed(Decision::Hold, Failure::ExitCode, Some(1)),
        );
    }

    #[test]
    fn a_signal() {
        let expected = if cfg!(windows) {
            // Windows has no signals: Node ends the process with code 1.
            failed(Decision::Deny, Failure::ExitCode, Some(1))
        } else {
            Seen {
                signal: Some("SIGKILL"),
                ..failed(Decision::Deny, Failure::Signal, None)
            }
        };
        exits(Event::ToolPre, &["signal"], expected);
    }

    #[test]
    fn stdout_of_exactly_64_kib() {
        exits(Event::ToolPre, &["flood", "65536", "exit"], OK);
    }

    /// The program is still running when the bound is passed.
    #[test]
    fn stdout_over_64_kib() {
        local(async {
            let bench = Bench::new().await;
            let request = node_hook(Event::ToolPre, &["flood", "65537"]).await;
            let Some(result) = bench.run(request).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.failure, Some(Failure::StdoutOverBound));
            assert_eq!(result.completion, bench.ended());
            assert!(result.scratch_removed);
        });
    }

    #[test]
    fn a_failure_counts_as_continue_with_on_failure_continue() {
        local(async {
            let bench = Bench::new().await;
            let request = HookCommandRequest {
                on_failure: Some(HookOnFailure::Continue),
                ..node_hook(Event::StepPre, &["exit", "1"]).await
            };
            let Some(result) = bench.run(request).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.decision, Decision::Continue);
            assert_eq!(result.failure, Some(Failure::ExitCode));
        });
    }

    #[test]
    fn a_timeout_kills_the_program_and_counts_as_the_failure_decision() {
        local(async {
            let bench = Bench::new().await;
            let request = HookCommandRequest {
                timeout_seconds: 1,
                ..node_hook(Event::ToolPre, &["hang"]).await
            };
            let Some(result) = bench.run(request).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Timeout);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.failure, Some(Failure::Timeout));
            assert_eq!(
                result.message.as_deref(),
                Some("did not finish within 1 s (the process tree was stopped)")
            );
            assert_eq!(result.completion, bench.ended());
            assert!(result.duration_ms >= 1_000);
        });
    }

    #[test]
    fn a_program_that_ignores_sigterm_is_still_stopped() {
        local(async {
            let bench = Bench::new().await;
            let request = HookCommandRequest {
                timeout_seconds: 1,
                ..node_hook(Event::StepPre, &["hang-ignoring-term"]).await
            };
            let Some(result) = bench.run(request).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Timeout);
            assert_eq!(result.decision, Decision::Block);
            assert_eq!(result.completion, bench.ended());
            assert!(result.scratch_removed);
        });
    }

    #[test]
    fn a_grandchild_is_killed_with_its_parent_at_the_timeout() {
        local(async {
            let bench = Bench::new().await;
            let request = HookCommandRequest {
                timeout_seconds: 3,
                ..node_hook(Event::ToolPre, &["grandchild", &bench.file("grandchild")]).await
            };
            let Some(result) = bench.run(request).await else {
                return;
            };
            // The grandchild never closes the stdout and stderr it inherited; the end is verified only
            // once it too has gone.
            let grandchild: Where = bench.read("grandchild");
            let _leftover = bench.leftover(&grandchild);
            assert!(grandchild.pid > 0);
            assert_eq!(result.outcome, Outcome::Timeout);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.completion, bench.ended());
            assert!(result.scratch_removed);
            assert!(!grandchild.still_running());
        });
    }

    /// The hook wrote a valid decision and exited 0; what it left behind was found when it exited, not
    /// at the timeout, and stopped before the result was given.
    fn leaves_something_running(event: Event, decision: Decision, mode: &'static str, how: &'static [&'static str]) {
        local(async {
            let bench = Bench::new().await;
            let file = bench.file("left");
            let args = [&[mode, file.as_str()], how].concat();
            let Some(result) = bench.run(node_hook(event, &args).await).await else {
                return;
            };
            let left: Where = bench.read("left");
            let _leftover = bench.leftover(&left);
            // On Windows Node keeps a child that is not `detached` in a job that ends with the Node
            // process, so when the fixture exits its child does too, and the hook's answer stands.
            if cfg!(windows) && !how.contains(&"setsid") {
                assert_eq!((result.outcome, result.decision), (Outcome::Ok, Decision::Continue));
                assert_eq!(result.completion, bench.ended());
                assert!(result.scratch_removed);
                assert!(!left.still_running());
                return;
            }
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.decision, decision);
            assert_eq!(result.failure, Some(Failure::LeftRunning));
            assert_eq!(
                result.message.as_deref(),
                Some("a process it started was still running after it exited (found when it exited)")
            );
            assert_eq!(result.exit_code, Some(0));
            assert_eq!(result.completion, bench.ended());
            assert!(result.scratch_removed);
            assert!(result.duration_ms < 10_000);
            assert!(!left.still_running());
        });
    }

    #[test]
    fn a_child_that_keeps_the_pipes_open_after_the_parent_exits_is_never_a_success() {
        leaves_something_running(Event::ToolPre, Decision::Deny, "orphan", &[]);
    }

    // A harmless, bounded descendant (`sleep` for at most 20 s) that closes every pipe it was given
    // and outlives the program.

    #[test]
    fn a_descendant_in_the_hooks_process_group_is_stopped() {
        leaves_something_running(Event::StepCompleting, Decision::Fail, "detach", &["20000"]);
    }

    #[test]
    fn a_descendant_after_setsid_is_stopped() {
        leaves_something_running(Event::StepCompleting, Decision::Fail, "detach", &["20000", "setsid"]);
    }

    #[test]
    fn a_descendant_after_setsid_with_an_empty_environment_is_stopped() {
        leaves_something_running(
            Event::StepCompleting,
            Decision::Fail,
            "detach",
            &["20000", "setsid", "scrub"],
        );
    }

    /// The gap the `/proc` scan of #1935 could not close (docs/hooks.md "Containment").
    #[test]
    fn a_descendant_after_setsid_with_an_empty_environment_in_the_root_is_stopped() {
        leaves_something_running(
            Event::StepCompleting,
            Decision::Fail,
            "detach",
            &["20000", "setsid", "scrub", "away"],
        );
    }

    #[test]
    fn a_program_that_leaves_nothing_running_gives_its_own_decision() {
        exits(Event::ToolPre, &["sleep", "50"], OK);
    }
}

mod the_payload_reaches_the_program_only_on_stdin {
    use super::*;

    const TITLE: &str =
        "$(touch pwned) `id` ; rm -rf / & echo %PATH% %USERPROFILE% \"quoted\" 'single'\nsecond line\r\nthird";

    #[derive(Deserialize)]
    struct Probe {
        argv: Vec<String>,
        stdin: String,
    }

    fn arrives(via: impl AsyncFnOnce(&str) -> HookCommandRequest) {
        local(async {
            let bench = Bench::new().await;
            let file = bench.file("probe");
            let payload = envelope_bytes(Event::ToolPre, |envelope| {
                envelope["payload"]["title"] = json!({ "text": TITLE, "length": TITLE.len() });
            });
            let request = HookCommandRequest {
                envelope: payload.clone(),
                ..via(&file).await
            };
            let Some(result) = bench.run(request).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Ok, "{result:?}");
            assert_eq!(result.decision, Decision::Continue);
            let seen: Probe = bench.read("probe");
            assert_eq!(seen.argv, ["probe", &file]);
            assert_eq!(seen.stdin.as_bytes(), payload);
            assert!(!bench.exists("pwned"));
        });
    }

    #[test]
    fn with_node_as_interpreter() {
        arrives(async |file| node_hook(Event::ToolPre, &["probe", file]).await);
    }

    #[test]
    fn with_node_as_the_program() {
        arrives(async |file| HookCommandRequest {
            program: pinned(node()).await,
            interpreter: None,
            ..node_hook(Event::ToolPre, &[&fixture("hook.mjs"), "probe", file]).await
        });
    }

    #[test]
    fn through_the_systems_own_shell() {
        let (probe, shell) = if cfg!(windows) {
            ("probe.cmd", HookShell::Cmd)
        } else {
            ("probe.sh", HookShell::Sh)
        };
        arrives(async |file| HookCommandRequest {
            program: pinned(&fixture(probe)).await,
            interpreter: None,
            shell: Some(shell),
            env: [("NODE_BIN".to_owned(), EnvValue::String(node().to_owned()))].into(),
            ..node_hook(Event::ToolPre, &["probe", file]).await
        });
    }
}

mod environment_and_working_directory {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Probe {
        env: BTreeMap<String, String>,
        cwd: String,
        cwd_mode: u32,
    }

    /// A variable Cargo gives every test: one of the daemon's own that no hook may see.
    const SENTINEL: &str = "CARGO_MANIFEST_DIR";
    /// Another, which stands for a secret.
    const TOKEN: &str = "CARGO_PKG_NAME";

    /// Variables the Windows runtime copies into every child's environment when absent.
    const WINDOWS_RUNTIME_ENV: [&str; 11] = [
        "HOMEDRIVE",
        "HOMEPATH",
        "LOGONSERVER",
        "PATH",
        "SYSTEMDRIVE",
        "SYSTEMROOT",
        "TEMP",
        "USERDOMAIN",
        "USERNAME",
        "USERPROFILE",
        "WINDIR",
    ];

    #[test]
    fn a_hook_inherits_only_the_allow_list_orrerys_variables_and_its_own_env() {
        local(async {
            let daemon_only = std::env::var(SENTINEL).expect("run by cargo");
            let bench = Bench::new().await;
            let request = HookCommandRequest {
                env: [("LITERAL_VAR".to_owned(), EnvValue::String("literal".to_owned()))].into(),
                run: Some(HookCommandRun {
                    id: "run_1".to_owned(),
                    step_run_id: Some("step_1".to_owned()),
                    workspace_dir: Some("/work/space".to_owned()),
                }),
                ..node_hook(Event::StepPre, &["probe", &bench.file("probe")]).await
            };
            let Some(result) = bench.run(request).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Ok, "{result:?}");
            let Probe { mut env, cwd, cwd_mode } = bench.read("probe");
            assert!(!env.contains_key(SENTINEL));
            assert!(!env.values().any(|value| *value == daemon_only));
            if cfg!(windows) {
                // What the system's runtime gives every child besides, by the names it has them under.
                let given = [
                    &HOOK_INHERITED_ENV[..],
                    &HOOK_INHERITED_ENV_WINDOWS,
                    &WINDOWS_RUNTIME_ENV,
                ]
                .concat();
                env.retain(|name, _| !given.iter().any(|given| given.eq_ignore_ascii_case(name)));
                // Where Wine stands in for Windows, it gives every program these.
                if std::env::var_os("WINEPREFIX").is_some() {
                    env.retain(|name, _| !name.starts_with("WINE"));
                }
            }
            for name in HOOK_INHERITED_ENV {
                if !cfg!(windows) {
                    assert_eq!(env.remove(name), std::env::var(name).ok(), "{name}");
                }
            }
            // The working directory is the scratch directory: fresh, owner-only, removed afterwards.
            assert_eq!(env.remove("ORRERY_HOOK_SCRATCH").as_ref(), Some(&cwd));
            assert!(cwd.starts_with(&bench.root()));
            if !cfg!(windows) {
                assert_eq!(cwd_mode, 0o700);
            }
            assert!(!std::path::Path::new(&cwd).exists());
            assert!(result.scratch_removed);
            let rest: Vec<_> = env
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            assert_eq!(
                rest,
                [
                    ("LITERAL_VAR", "literal"),
                    ("ORRERY_HOOK_DELIVERY_ID", DELIVERY_ID),
                    ("ORRERY_HOOK_EVENT", "step.pre"),
                    ("ORRERY_HOOK_ID", "fixture"),
                    ("ORRERY_RUN_ID", "run_1"),
                    ("ORRERY_STEP_RUN_ID", "step_1"),
                    ("ORRERY_WORKSPACE_DIR", "/work/space"),
                ]
            );
        });
    }

    async fn with_token(args: &[&str]) -> HookCommandRequest {
        let token = orrery_js::json::from_value(json!({ "secret": "tok" })).unwrap();
        HookCommandRequest {
            env: [("TOKEN".to_owned(), token)].into(),
            ..node_hook(Event::ToolPre, args).await
        }
    }

    #[test]
    fn a_secret_reference_is_delivered_after_the_use_check_and_redacted_from_stderr() {
        local(async {
            let secret = std::env::var(TOKEN).expect("run by cargo");
            let bench = Bench::new().await;
            let uses = Rc::new(RefCell::new(Vec::new()));
            let asked = uses.clone();
            let catalog = json!({ "tok": { "host": "local", "provider": "env", "name": TOKEN } });
            let secrets = HookSecrets {
                catalog: orrery_js::json::from_value(catalog).unwrap(),
                host_id: "local".to_owned(),
                authorize: Rc::new(move |uses| {
                    asked.borrow_mut().extend(uses);
                    Box::pin(async { Ok(()) })
                }),
                read: None,
            };
            let options = || HookRunnerOptions {
                secrets: Some(secrets.clone()),
                ..bench.options()
            };
            let request = with_token(&["probe", &bench.file("probe")]).await;
            let Some(probed) = bench.run_with(request, options()).await else {
                return;
            };
            assert_eq!(probed.outcome, Outcome::Ok, "{probed:?}");
            let Probe { env, .. } = bench.read("probe");
            assert_eq!(env.get("TOKEN"), Some(&secret));
            assert!(!env.contains_key(TOKEN));
            {
                let uses = uses.borrow();
                let [used] = uses.as_slice() else {
                    panic!("asked for {uses:?}");
                };
                assert_eq!(
                    (used.secret.as_str(), used.provider, used.host_id.as_str()),
                    ("tok", "env", "local")
                );
                assert_eq!(
                    (used.hook_id.as_str(), used.delivery_id.as_str()),
                    ("fixture", DELIVERY_ID)
                );
            }

            let request = with_token(&["stderr-env", "TOKEN", "2"]).await;
            let blocked = bench.run_with(request, options()).await.unwrap();
            assert_eq!(blocked.outcome, Outcome::Blocked);
            assert_eq!(blocked.decision, Decision::Deny);
            assert_eq!(blocked.reason.as_deref(), Some("[REDACTED]"));
            assert_eq!(blocked.stderr, "[REDACTED]");
        });
    }

    #[test]
    fn no_secret_is_delivered_without_a_use_check_and_nothing_starts() {
        local(async {
            let bench = Bench::new().await;
            let Some(result) = bench.run(with_token(&["empty"]).await).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.failure, Some(Failure::Secret));
            assert_eq!(result.completion, HookCompletion::NotStarted);
        });
    }

    #[test]
    fn the_callers_values_are_redacted_from_a_decisions_text() {
        local(async {
            let bench = Bench::new().await;
            let said = r#"{"decision":"deny","reason":"token is run-secret-1"}"#;
            let options = HookRunnerOptions {
                redact: vec!["run-secret-1".to_owned()],
                ..bench.options()
            };
            let request = node_hook(Event::ToolPre, &["print", said]).await;
            let Some(result) = bench.run_with(request, options).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Blocked);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.reason.as_deref(), Some("token is [REDACTED]"));
        });
    }
}

mod refusals_before_anything_starts {
    use super::*;

    /// `envelope` is refused as `why`, and the program is not started.
    fn refuses(envelope: Vec<u8>, why: &str) {
        local(async {
            let bench = Bench::new().await;
            let request = HookCommandRequest {
                envelope,
                ..node_hook(Event::ToolPre, &["probe", &bench.file("probe")]).await
            };
            let result = run_hook_command(request, bench.options()).await.unwrap();
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.failure, Some(Failure::Refused));
            assert_eq!(result.completion, HookCompletion::NotStarted);
            let message = result.message.unwrap();
            assert!(message.starts_with(why), "{message}");
            assert!(!bench.exists("probe"));
        });
    }

    fn not_deliverable(envelope: Vec<u8>) {
        refuses(envelope, "the envelope is not deliverable: ");
    }

    fn for_another(envelope: Vec<u8>) {
        refuses(envelope, "the envelope is for another hook, event or delivery");
    }

    #[test]
    fn an_envelope_not_redacted() {
        not_deliverable(envelope_bytes(Event::ToolPre, |envelope| {
            envelope["limits"] = json!({ "truncated": [], "redacted": false });
        }));
    }

    #[test]
    fn content_text_in_a_summary() {
        not_deliverable(envelope_bytes(Event::PromptPre, |envelope| {
            envelope["payload"]["prompt"]["text"] = "the prompt".into();
        }));
    }

    #[test]
    fn an_absolute_path_in_a_summary() {
        not_deliverable(envelope_bytes(Event::ToolPre, |envelope| {
            envelope["payload"]["paths"] = json!(["/etc/hosts"]);
        }));
    }

    #[test]
    fn an_envelope_over_the_summary_bound() {
        not_deliverable(envelope_bytes(Event::ToolPre, |envelope| {
            envelope["payload"]["paths"] = (0..7_000).map(|i| format!("src/f{i}.ts")).collect::<Vec<_>>().into();
        }));
    }

    #[test]
    fn an_envelope_that_is_not_canonical() {
        let spaced = orrery_js::json::stringify_indent(&envelope_for(Event::ToolPre, |_| {}), 2);
        not_deliverable(spaced.into_bytes());
    }

    #[test]
    fn an_envelope_that_is_not_json() {
        not_deliverable(br#"{"version":1"#.to_vec());
    }

    #[test]
    fn an_envelope_for_another_event() {
        for_another(envelope_bytes(Event::StepPre, |_| {}));
    }

    #[test]
    fn an_envelope_for_another_delivery() {
        for_another(envelope_bytes(Event::ToolPre, |envelope| {
            envelope["deliveryId"] = "hd_other".into();
        }));
    }

    #[test]
    fn an_envelope_for_another_hook() {
        for_another(envelope_bytes(Event::ToolPre, |envelope| {
            envelope["hookId"] = "other-hook".into();
        }));
    }

    fn other_bytes(path: String) -> PinnedHookProgram {
        PinnedHookProgram {
            path,
            digest: format!("sha256:{}", "0".repeat(64)),
        }
    }

    #[test]
    fn a_pinned_program_whose_bytes_differ_from_its_digest() {
        local(async {
            let bench = Bench::new().await;
            let request = HookCommandRequest {
                program: other_bytes(fixture("hook.mjs")),
                ..node_hook(Event::ToolPre, &["probe", &bench.file("probe")]).await
            };
            let result = run_hook_command(request, bench.options()).await.unwrap();
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.failure, Some(Failure::Refused));
            assert_eq!(result.completion, HookCompletion::NotStarted);
            assert!(!bench.exists("probe"));
        });
    }

    #[test]
    fn a_cmd_program_without_shell_cmd() {
        local(async {
            let bench = Bench::new().await;
            let request = HookCommandRequest {
                program: other_bytes(fixture("probe.cmd")),
                interpreter: None,
                ..node_hook(Event::ToolPre, &[]).await
            };
            let result = run_hook_command(request, bench.options()).await.unwrap();
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.failure, Some(Failure::Refused));
            assert_eq!(result.completion, HookCompletion::NotStarted);
        });
    }

    #[test]
    fn a_timeout_outside_the_events_bounds() {
        local(async {
            let bench = Bench::new().await;
            for timeout_seconds in [0, 31] {
                let request = HookCommandRequest {
                    timeout_seconds,
                    ..node_hook(Event::ToolPre, &["empty"]).await
                };
                let result = run_hook_command(request, bench.options()).await.unwrap();
                assert_eq!(result.outcome, Outcome::Failed);
                assert_eq!(result.failure, Some(Failure::Refused));
                assert_eq!(
                    result.message.as_deref(),
                    Some("the timeout is whole seconds from 1 to 30 for tool.pre")
                );
            }
        });
    }

    #[test]
    fn an_interpreter_that_does_not_exist_cannot_start() {
        local(async {
            let bench = Bench::new().await;
            let missing = if cfg!(windows) {
                r"C:\orrery-missing\node.exe"
            } else {
                "/orrery-missing/node"
            };
            let request = HookCommandRequest {
                interpreter: Some(missing.to_owned()),
                ..node_hook(Event::ToolPre, &["empty"]).await
            };
            let Some(result) = bench.run(request).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.failure, Some(Failure::Spawn));
            assert_eq!(result.message.as_deref(), Some("could not start: ENOENT"));
            assert!(result.scratch_removed);
        });
    }

    #[test]
    fn a_cancelled_delivery() {
        local(async {
            let bench = Bench::new().await;
            let controller = AbortController::new();
            controller.abort(AbortReason::Default);
            let options = HookRunnerOptions {
                signal: Some(controller.signal()),
                ..bench.options()
            };
            let request = node_hook(Event::ToolPre, &["empty"]).await;
            let Some(result) = bench.run_with(request, options).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Failed);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.failure, Some(Failure::Cancelled));
            assert_eq!(result.completion, HookCompletion::NotStarted);
        });
    }

    #[test]
    fn the_hooks_flag_off() {
        local(async {
            let bench = Bench::new().await;
            let _off = only_features(&[]);
            let request = node_hook(Event::ToolPre, &["empty"]).await;
            let error = run_hook_command(request, bench.options()).await.unwrap_err();
            assert_eq!(*error.code(), ErrorCode::NotSupported);
        });
    }
}

/// Not in the TypeScript suite: the caller's signal while the program runs.
#[test]
fn a_delivery_cancelled_while_it_runs_is_stopped() {
    local(async {
        let bench = Bench::new().await;
        let controller = AbortController::new();
        let options = HookRunnerOptions {
            signal: Some(controller.signal()),
            ..bench.options()
        };
        let file = bench.file("grandchild");
        let request = node_hook(Event::ToolPre, &["grandchild", &file]).await;
        let stop = async {
            // The fixture writes the file once its child runs; then it hangs.
            while !std::fs::read_to_string(&file).is_ok_and(|text| text.ends_with('}')) && bench.choice.is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            controller.abort(AbortReason::Default);
        };
        let (result, ()) = tokio::join!(bench.run_with(request, options), stop);
        let Some(result) = result else {
            return;
        };
        let grandchild: Where = bench.read("grandchild");
        let _leftover = bench.leftover(&grandchild);
        assert_eq!(result.outcome, Outcome::Failed);
        assert_eq!(result.failure, Some(Failure::Cancelled));
        assert_eq!(
            result.message.as_deref(),
            Some("cancelled the process tree was stopped")
        );
        assert_eq!(result.completion, bench.ended());
        assert!(!grandchild.still_running());
    });
}

/// Not in the TypeScript suite: the caller's signal between the last look before the start and the program's.
#[test]
fn a_delivery_cancelled_just_before_its_program_starts_is_stopped() {
    local(async {
        let bench = Bench::new().await;
        let controller = AbortController::new();
        let cancel = controller.clone();
        let secrets = HookSecrets {
            catalog: orrery_js::json::from_value(json!({
                "tok": { "host": "local", "provider": "env", "name": "NOT_READ" },
            }))
            .unwrap(),
            host_id: "local".to_owned(),
            authorize: Rc::new(|_| Box::pin(async { Ok(()) })),
            read: Some(Rc::new(move |_, _, _| {
                // Once the runner waits again, which it does for its scratch directory.
                let cancel = cancel.clone();
                orrery_base::spawn(async move { cancel.abort(AbortReason::Default) });
                Box::pin(async { Ok("a value".to_owned()) })
            })),
        };
        let options = HookRunnerOptions {
            signal: Some(controller.signal()),
            secrets: Some(secrets),
            ..bench.options()
        };
        let request = HookCommandRequest {
            env: [(
                "TOKEN".to_owned(),
                orrery_js::json::from_value(json!({ "secret": "tok" })).unwrap(),
            )]
            .into(),
            ..node_hook(Event::ToolPre, &["hang"]).await
        };
        let run = bench.run_with(request, options);
        let result = tokio::time::timeout(std::time::Duration::from_secs(20), run).await;
        let Some(result) = result.expect("the program is stopped") else {
            return;
        };
        assert_eq!(result.failure, Some(Failure::Cancelled));
        assert_eq!(
            result.message.as_deref(),
            Some("cancelled the process tree was stopped")
        );
        // It may be stopped before its holder has started it.
        assert!([HookCompletion::NotStarted, bench.ended()].contains(&result.completion));
    });
}

mod the_concurrency_limit {
    use super::*;

    #[test]
    fn a_run_waiting_for_a_slot_spends_its_own_timeout_and_starts_nothing() {
        local(async {
            let bench = Bench::new().await;
            let slots = slots(1);
            let held = slots
                .acquire(&AbortController::new().signal(), Event::ToolPre)
                .await
                .unwrap();
            let request = HookCommandRequest {
                timeout_seconds: 1,
                ..node_hook(Event::ToolPre, &["probe", &bench.file("probe")]).await
            };
            let options = HookRunnerOptions {
                slots: slots.clone(),
                ..bench.options()
            };
            let Some(result) = bench.run_with(request, options).await else {
                return;
            };
            assert_eq!(result.outcome, Outcome::Timeout);
            assert_eq!(result.decision, Decision::Deny);
            assert_eq!(result.failure, Some(Failure::Timeout));
            assert_eq!(result.completion, HookCompletion::NotStarted);
            assert!(!bench.exists("probe"));
            assert_eq!(slots.waiting(), 0);
            held.release();
            assert_eq!(slots.running(), 0);
        });
    }

    #[test]
    fn a_run_gives_its_slot_back_when_it_finishes() {
        local(async {
            let bench = Bench::new().await;
            let slots = slots(1);
            let options = HookRunnerOptions {
                slots: slots.clone(),
                ..bench.options()
            };
            let request = node_hook(Event::ToolPre, &["exit", "1"]).await;
            run_hook_command(request, options).await.unwrap();
            assert_eq!(slots.running(), 0);
        });
    }
}

#[test]
fn a_json_value_is_what_the_fixture_read() {
    // The golden envelopes are the contract's: a changed one would change every case above.
    let envelope = envelope_for(Event::ToolPre, |_| {});
    assert_eq!(envelope["event"], Json::from("tool.pre"));
    assert_eq!(envelope["limits"]["redacted"], Json::from(true));
}
