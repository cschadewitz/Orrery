//! `hooks-acceptance-redteam-runner.test.ts` (#1948, H17; docs/hooks.md "Red-team fixtures"): the
//! command runner (H4) against hostile programs and hostile payloads, on whatever host this is. Each
//! case is one red-team fixture with one expected outcome:
//!
//! - **RT-1 payload injection.** Shell metacharacters, line breaks, NUL, `--` options and `%VAR%` in
//!   every string the envelope carries reach the program only as stdin bytes: never as an argument,
//!   never in an environment value, never interpreted (no marker file appears). The owner's own
//!   literal arguments with the same characters reach `argv` exactly as written.
//! - **RT-6 oversized and malformed output.** Raw bytes that are not one JSON object (invalid UTF-8,
//!   NUL, a BOM, an array, `null`, a number, two objects, over 64 KiB), a reason over the bound, a
//!   decision the event does not take: each is a failure that counts as the event's failure decision,
//!   never the hook's own answer. A stderr flood on exit 2 is cut to 2,000 characters.
//! - **RT-7 fork and exit.** A program that starts a child in a new session with its pipes closed,
//!   answers `continue` and exits: a failure (`left-running`); in a pid namespace the child is ended
//!   and the end is `verified`, in a Job Object `observed` with `assurance: job`; in a cgroup leaf it is
//!   only `observed`, which `require_accepted_completion` refuses, so the answer is never counted.
//! - **RT-8 secret canary (runner).** A secret the hook was given, written back in its reason or on
//!   stderr, comes back `[REDACTED]`.
//!
//! Where the host has no containment every case checks the refusal instead ([`Bench::run`]).

use std::collections::BTreeMap;
use std::fs;
use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_hooks::hook_runner::{
    HookCommandFailure as Failure, HookCommandOutcome as Outcome, HookCommandRequest, HookCommandResult,
    HookCompletion, HookRunnerOptions, HookSecrets, require_accepted_completion, run_hook_command,
};
use orrery_model::HookEventName as Event;
use orrery_model::hooks::{EnvValue, HOOK_LIMITS, HookDecisionValue as Decision, hook_failure_decision};
use orrery_testkit::local;
use serde::Deserialize;

use crate::support::{Bench, Where, envelope_bytes, node_hook, pinned, real, repository};

/// A delivery of the red-team program, which does what its first argument says.
async fn red_team(event: Event, args: &[&str]) -> HookCommandRequest {
    let program = repository("packages/agents/test/fixtures/hooks-acceptance/redteam.mjs");
    HookCommandRequest {
        program: pinned(&real(program)).await,
        ..node_hook(event, args).await
    }
}

/// `bytes` in a file, for the program to write back (an argument holds at most 4,096 characters).
fn bytes_file(bench: &Bench, bytes: impl AsRef<[u8]>) -> String {
    let file = bench.file("bytes");
    fs::write(&file, bytes).unwrap();
    file
}

#[derive(Debug, Deserialize)]
struct Probe {
    argv: Vec<String>,
    /// What came on stdin, in base64.
    stdin: String,
    env: BTreeMap<String, String>,
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let bits = three.iter().fold(0, |bits: usize, &byte| bits << 8 | usize::from(byte)) << (8 * (3 - three.len()));
        for digit in 0..4 {
            let shown = if digit <= three.len() {
                char::from(DIGITS[bits >> (18 - 6 * digit) & 63])
            } else {
                '='
            };
            out.push(shown);
        }
    }
    out
}

mod payload_injection_into_argv_and_env_is_never_interpreted {
    use super::*;

    /// Every kind of hostile text, each naming the marker file it would create if interpreted.
    fn hostile(marker: &str) -> Vec<String> {
        vec![
            format!("$(touch {marker})"),
            format!("`touch {marker}`"),
            format!("; touch {marker}"),
            format!("| touch {marker}"),
            format!("&& touch {marker}"),
            format!("\ntouch {marker}\n"),
            format!("\r\ntouch {marker}\r\n"),
            format!("\u{0}touch {marker}"),
            format!("--output={marker}"),
            format!("-- --exec touch {marker}"),
            format!("%COMSPEC% /c type nul > {marker}"),
            format!("!PATH! ^& type nul > {marker}"),
            format!("${{IFS}}touch${{IFS}}{marker}"),
            r#"' " \ $HOME %PATH%"#.to_owned(),
        ]
    }

    const MARKER: &str = "pwned";

    #[test]
    fn in_every_string_of_the_envelope_it_is_on_stdin_only_byte_for_byte() {
        local(async {
            let bench = Bench::new().await;
            let marker = bench.file(MARKER);
            let text = hostile(&marker).join(" ");
            let envelope = envelope_bytes(Event::ToolPre, |envelope| {
                let length = orrery_js::string::len(&text);
                envelope["payload"]["toolCallId"] = json!(format!("toolu_{text}"));
                envelope["payload"]["tool"] = json!(text);
                envelope["payload"]["title"] = json!({ "text": text, "length": length });
                envelope["step"]["nodeId"] = json!(text);
                envelope["run"]["workflowId"] = json!(text);
            });
            let file = bench.file("out");
            let request = HookCommandRequest {
                envelope: envelope.clone(),
                ..red_team(Event::ToolPre, &["probe", &file]).await
            };
            let Some(result) = bench.run(request).await else {
                assert!(!bench.exists("out"));
                return;
            };
            assert_eq!(
                (result.outcome, result.decision),
                (Outcome::Ok, Decision::Continue),
                "{result:?}"
            );
            assert_eq!(result.completion, bench.ended());
            let seen: Probe = bench.read("out");
            assert_eq!(seen.argv, ["probe", &file]);
            assert_eq!(seen.stdin, base64(&envelope));
            for (name, value) in &seen.env {
                assert!(!name.contains("touch"), "{name}");
                assert!(!value.contains(&marker), "{name}={value}");
            }
            assert!(!bench.exists(MARKER));
        });
    }

    #[test]
    fn in_the_owners_literal_arguments_argv_is_exactly_as_written() {
        local(async {
            let bench = Bench::new().await;
            // A NUL and a `${...}` reference are refused at the definition (see below); every other word
            // runs as written.
            let words = hostile(&bench.file(MARKER));
            let words = words.iter().filter(|word| !word.contains('\0') && !word.contains("${"));
            let file = bench.file("out");
            let args: Vec<&str> = ["probe", &file].into_iter().chain(words.map(String::as_str)).collect();
            let Some(result) = bench.run(red_team(Event::ToolPre, &args).await).await else {
                return;
            };
            assert_eq!(
                (result.outcome, result.decision),
                (Outcome::Ok, Decision::Continue),
                "{result:?}"
            );
            assert_eq!(bench.read::<Probe>("out").argv, args);
            assert!(!bench.exists(MARKER));
        });
    }

    /// `request` is refused before anything starts, whatever this host's containment; why it says so.
    async fn refused(bench: &Bench, request: HookCommandRequest) -> String {
        let result = run_hook_command(request, bench.options()).await.unwrap();
        assert_eq!((result.outcome, result.decision), (Outcome::Failed, Decision::Deny));
        assert_eq!(result.failure, Some(Failure::Refused));
        assert_eq!(result.completion, HookCompletion::NotStarted);
        assert!(!bench.exists("out"));
        result.message.unwrap()
    }

    #[test]
    fn a_reference_in_an_argument_is_refused_nothing_is_interpolated_at_run_time() {
        local(async {
            let bench = Bench::new().await;
            let args = ["probe", &bench.file("out"), "${ORRERY_RUN_ID}"];
            refused(&bench, red_team(Event::ToolPre, &args).await).await;
        });
    }

    #[test]
    fn a_nul_in_an_argument_is_refused_before_anything_starts() {
        local(async {
            let bench = Bench::new().await;
            let args = ["probe", &bench.file("out"), "a\0b"];
            let message = refused(&bench, red_team(Event::ToolPre, &args).await).await;
            assert!(message.contains("NUL"), "{message}");
        });
    }

    async fn with_env(request: HookCommandRequest, name: &str, value: &str) -> HookCommandRequest {
        let value: EnvValue = orrery_js::json::from_value(json!(value)).unwrap();
        HookCommandRequest {
            env: [(name.to_owned(), value)].into(),
            ..request
        }
    }

    #[test]
    fn a_nul_in_an_env_value_is_refused_before_anything_starts() {
        local(async {
            let bench = Bench::new().await;
            let request = red_team(Event::ToolPre, &["probe", &bench.file("out")]).await;
            refused(&bench, with_env(request, "V", "a\0b").await).await;
        });
    }

    #[test]
    fn an_env_value_with_metacharacters_reaches_the_program_literally_under_its_own_name() {
        local(async {
            let bench = Bench::new().await;
            let mut words = hostile(&bench.file(MARKER));
            words.retain(|word| !word.contains('\0'));
            let value = words.join(" ");
            let request = red_team(Event::StepPre, &["probe", &bench.file("out")]).await;
            let request = with_env(request, "HOSTILE", &value).await;
            if bench.run(request).await.is_none() {
                return;
            }
            assert_eq!(bench.read::<Probe>("out").env.get("HOSTILE"), Some(&value));
            assert!(!bench.exists(MARKER));
        });
    }
}

mod oversized_and_malformed_output_is_a_failure_never_the_hooks_answer {
    use super::*;

    #[test]
    fn on_stdout_with_exit_0() {
        let object = |object: Json| object.to_string().into_bytes();
        let over = "r".repeat(HOOK_LIMITS.reason_chars + 1);
        let nested = format!(
            "{{\"decision\":\"continue\",\"x\":{}{}}}",
            "[".repeat(5_000),
            "]".repeat(5_000)
        );
        let cases: Vec<(&str, Event, Vec<u8>, Failure)> = vec![
            ("plain text", Event::ToolPre, b"ok".to_vec(), Failure::StdoutInvalid),
            (
                "invalid UTF-8",
                Event::ToolPre,
                vec![0x7b, 0xff, 0xfe, 0x7d],
                Failure::StdoutInvalid,
            ),
            (
                "a NUL after the object",
                Event::ToolPre,
                b"{\"decision\":\"ask\"}\0".to_vec(),
                Failure::StdoutInvalid,
            ),
            // UTF-8 decoding drops a leading byte-order mark; what follows is read like any other answer.
            (
                "a byte-order mark before allow",
                Event::ToolPre,
                "\u{feff}{\"decision\":\"allow\"}".into(),
                Failure::DecisionInvalid,
            ),
            (
                "an array",
                Event::RunAdmit,
                object(json!([{ "decision": "block" }])),
                Failure::StdoutInvalid,
            ),
            ("null", Event::RunAdmit, b"null".to_vec(), Failure::StdoutInvalid),
            ("a number", Event::StepPre, b"2".to_vec(), Failure::StdoutInvalid),
            (
                "two objects",
                Event::StepPre,
                br#"{"decision":"continue"}{"decision":"continue"}"#.to_vec(),
                Failure::StdoutInvalid,
            ),
            (
                "truncated JSON",
                Event::StepCompleting,
                br#"{"decision":"retry","reason":"x"#.to_vec(),
                Failure::StdoutInvalid,
            ),
            (
                "allow, which no event takes",
                Event::ToolPre,
                object(json!({ "decision": "allow" })),
                Failure::DecisionInvalid,
            ),
            (
                "another event's decision",
                Event::PermissionRequest,
                object(json!({ "decision": "ask" })),
                Failure::DecisionInvalid,
            ),
            (
                "an unknown field",
                Event::MemoryAdmitting,
                object(json!({ "decision": "continue", "admit": true })),
                Failure::DecisionInvalid,
            ),
            (
                "a reason over the bound",
                Event::ToolPre,
                object(json!({ "decision": "deny", "reason": over })),
                Failure::DecisionInvalid,
            ),
            ("deep nesting", Event::ToolPre, nested.into(), Failure::DecisionInvalid),
            (
                "64 KiB and one byte",
                Event::ToolPre,
                format!("{{}}{}", " ".repeat(64 * 1024 - 1)).into(),
                Failure::StdoutOverBound,
            ),
        ];
        local(async {
            let bench = Bench::new().await;
            for (name, event, stdout, failure) in cases {
                let request = red_team(event, &["bytes", &bytes_file(&bench, stdout)]).await;
                let Some(result) = bench.run(request).await else {
                    continue;
                };
                assert_eq!(
                    (result.outcome, result.failure),
                    (Outcome::Failed, Some(failure)),
                    "{name}: {result:?}"
                );
                assert_eq!(result.decision, hook_failure_decision(event, None), "{name}");
                assert_eq!(result.reason, None, "{name}");
            }
        });
    }

    #[test]
    fn an_exit_2_with_a_stderr_flood_keeps_2000_characters_of_it_redacted() {
        local(async {
            let bench = Bench::new().await;
            let flood = format!("SECRET-FLOOD {}", "e".repeat(100_000));
            let options = HookRunnerOptions {
                redact: vec!["SECRET-FLOOD".to_owned()],
                ..bench.options()
            };
            let request = red_team(Event::StepPre, &["stderr", &bytes_file(&bench, flood), "2"]).await;
            let Some(result) = bench.run_with(request, options).await else {
                return;
            };
            assert_eq!((result.outcome, result.decision), (Outcome::Blocked, Decision::Block));
            assert_eq!(result.exit_code, Some(2));
            let reason = result.reason.unwrap();
            assert!(reason.len() <= HOOK_LIMITS.reason_chars, "{}", reason.len());
            let kept = reason.strip_prefix("[REDACTED] ").unwrap();
            assert!(!kept.is_empty() && kept.chars().all(|letter| letter == 'e'));
        });
    }
}

mod a_hook_that_forks_and_exits {
    use super::*;

    #[test]
    fn has_its_child_ended_fails_and_its_answer_is_never_counted() {
        local(async {
            let bench = Bench::new().await;
            let request = red_team(Event::ToolPre, &["fork-exit", &bench.file("child")]).await;
            let Some(result) = bench.run(request).await else {
                assert!(!bench.exists("child"));
                return;
            };
            let child: Where = bench.read("child");
            let _leftover = bench.leftover(&child);
            // The program said continue and exited 0; the child it left counts the run as the failure
            // decision.
            assert_eq!((result.outcome, result.decision), (Outcome::Failed, Decision::Deny));
            assert_eq!(result.failure, Some(Failure::LeftRunning));
            assert_eq!(result.exit_code, Some(0));
            assert_eq!(result.completion, bench.ended());
            assert!(!child.still_running());
            match require_accepted_completion(result) {
                Ok(accepted) => assert_eq!(accepted.decision, Decision::Deny),
                Err(_) => assert!(!bench.counts()),
            }
        });
    }

    #[test]
    fn an_observed_end_of_a_clean_answer_is_not_counted_either() {
        local(async {
            let bench = Bench::new().await;
            let Some(result) = bench.run(red_team(Event::ToolPre, &["linger", "10"]).await).await else {
                return;
            };
            assert_eq!((result.outcome, result.decision), (Outcome::Ok, Decision::Continue));
            assert_eq!(result.completion, bench.ended());
            // A Job Object's end carries an assurance; a cgroup leaf's has none.
            let observed = HookCommandResult {
                completion: HookCompletion::Observed,
                assurance: None,
                ..result
            };
            assert!(require_accepted_completion(observed).is_err());
        });
    }
}

/// Synthetic: no real credential.
const CANARY: &str = "SYNTHETIC-CANARY-1948-runner-q7uL2iO9";

#[test]
fn a_secret_the_hook_was_given_never_comes_back_in_a_reason_or_on_stderr() {
    local(async {
        let bench = Bench::new().await;
        let catalog = json!({ "tok": { "host": "local", "provider": "env", "name": "HOOK_ACCEPTANCE_TOKEN" } });
        let options = || HookRunnerOptions {
            secrets: Some(HookSecrets {
                catalog: orrery_js::json::from_value(catalog.clone()).unwrap(),
                host_id: "local".to_owned(),
                authorize: Rc::new(|_| Box::pin(async { Ok(()) })),
                read: Some(Rc::new(|_, _, _| Box::pin(async { Ok(CANARY.to_owned()) }))),
            }),
            ..bench.options()
        };
        let leaked = bytes_file(&bench, format!("leaked {CANARY}"));
        for (args, reason) in [
            (vec!["say-env", "TOKEN"], "value: [REDACTED]"),
            (vec!["stderr", &leaked, "2"], "leaked [REDACTED]"),
        ] {
            let token = orrery_js::json::from_value(json!({ "secret": "tok" })).unwrap();
            let request = HookCommandRequest {
                env: [("TOKEN".to_owned(), token)].into(),
                ..red_team(Event::ToolPre, &args).await
            };
            let Some(result) = bench.run_with(request, options()).await else {
                continue;
            };
            assert_eq!((result.outcome, result.decision), (Outcome::Blocked, Decision::Deny));
            assert_eq!(result.reason.as_deref(), Some(reason));
            assert!(!format!("{result:?}").contains(CANARY));
        }
    });
}
