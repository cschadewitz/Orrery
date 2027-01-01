//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract" and
//! "Decisions"): what a finished command hook's exit and output mean. Pure.
//!
//! - Exit 0 and stdout empty (or only JSON whitespace): `continue`.
//! - Exit 0 and stdout exactly one JSON object that the event's decision schema accepts: that
//!   decision. Anything else on stdout (text, two objects, an array, invalid UTF-8, a field or a
//!   value the event does not take) is a failure.
//! - Exit 2: the event's strongest decision (`strongest_hook_decision`), with stderr as kept
//!   (redacted, at most 2,000 characters) as its reason when there is any. stdout is not read. On
//!   an observe event, whose strongest decision is `continue`, exit 2 is a failure.
//! - Any other exit code, or a signal: a failure.
//!
//! A failure counts as `hook_failure_decision(event, on_failure)`; that is applied by the runner.

use orrery_base::{Json, ProcessExit};
use orrery_js::{json, string};
use orrery_model::HookEventName;
use orrery_model::hooks::{
    HOOK_LIMITS, HookDecisionObject, is_hook_gate_event, parse_hook_decision, strongest_hook_decision,
};

orrery_schema::string_enum! {
    /// Why a command hook failed.
    pub enum HookCommandFailure {
        /// It could not run as given (command line, environment, platform, timeout, an envelope that is
        /// not deliverable or not this delivery's) or its pinned program's bytes do not match the digest
        /// it was trusted with.
        Refused = "refused",
        /// A secret reference in its `env` could not be delivered.
        Secret = "secret",
        /// The process could not start.
        Spawn = "spawn",
        /// It did not finish (exit, output closed and nothing found running) within its timeout, which
        /// includes any wait for a concurrency slot.
        Timeout = "timeout",
        /// The caller's signal stopped it.
        Cancelled = "cancelled",
        /// Something it started was found still running after it exited, whatever its exit and output
        /// said. That is stopped before the result is given.
        LeftRunning = "left-running",
        /// It wrote more than 64 KiB to stdout.
        StdoutOverBound = "stdout-over-bound",
        /// stdout after exit 0 was neither empty nor one JSON object.
        StdoutInvalid = "stdout-invalid",
        /// One JSON object the event's decision schema refuses.
        DecisionInvalid = "decision-invalid",
        /// An exit other than 0 or 2, or 2 on an observe event.
        ExitCode = "exit-code",
        /// A signal ended it.
        Signal = "signal",
    }
}

/// A failure and why, in Orrery's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookExitFailure {
    pub failure: HookCommandFailure,
    pub message: String,
}

fn failed<T>(failure: HookCommandFailure, message: impl Into<String>) -> Result<T, HookExitFailure> {
    Err(HookExitFailure {
        failure,
        message: message.into(),
    })
}

pub type HookExitOutcome = Result<HookDecisionObject, HookExitFailure>;

/// stdout after exit 0, as `event`'s decision or a failure.
pub fn parse_hook_stdout(event: HookEventName, stdout: &[u8]) -> HookExitOutcome {
    if stdout.len() > HOOK_LIMITS.stdout_bytes {
        return failed(HookCommandFailure::StdoutOverBound, "stdout is over 64 KiB");
    }
    let Ok(text) = std::str::from_utf8(stdout) else {
        return failed(HookCommandFailure::StdoutInvalid, "stdout is not UTF-8");
    };
    // A byte order mark is no part of the text.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if string::trim(text).is_empty() {
        return Ok(HookDecisionObject::default());
    }
    let value = match json::parse(text) {
        Ok(value @ Json::Object(_)) => value,
        // JavaScript reads any depth. This one stops far past what a decision holds (`json::MAX_DEPTH`),
        // so such an object is one no event's schema takes.
        Err(error) if error.message.starts_with("Nesting too deep") && string::trim(text).starts_with('{') => {
            return failed(
                HookCommandFailure::DecisionInvalid,
                format!("not a {event} decision: nested too deep"),
            );
        }
        _ => return failed(HookCommandFailure::StdoutInvalid, "stdout is not one JSON object"),
    };
    parse_hook_decision(event, &value).or_else(|issues| {
        let issue = issues.into_iter().next();
        let place = issue.as_ref().filter(|issue| !issue.path.is_empty()).map(|issue| {
            let path: Vec<String> = issue.path.iter().map(ToString::to_string).collect();
            format!("{}: ", path.join("."))
        });
        let message = issue.map_or_else(|| "invalid".to_owned(), |issue| issue.message);
        failed(
            HookCommandFailure::DecisionInvalid,
            format!("not a {event} decision: {}{message}", place.unwrap_or_default()),
        )
    })
}

/// A command hook's exit, its stdout and its kept stderr, as `event`'s decision or a failure.
pub fn hook_exit_outcome(event: HookEventName, exit: ProcessExit, stdout: &[u8], stderr: &str) -> HookExitOutcome {
    if let Some(signal) = exit.signal {
        return failed(HookCommandFailure::Signal, format!("ended by {signal}"));
    }
    match exit.code {
        Some(0) => parse_hook_stdout(event, stdout),
        Some(2) if !is_hook_gate_event(event) => failed(
            HookCommandFailure::ExitCode,
            format!("exit 2 on the observe event {event}"),
        ),
        Some(2) => Ok(HookDecisionObject {
            decision: Some(strongest_hook_decision(event)),
            reason: (!stderr.is_empty()).then(|| stderr.to_owned()),
            ..HookDecisionObject::default()
        }),
        Some(code) => failed(HookCommandFailure::ExitCode, format!("exit {code}")),
        None => failed(HookCommandFailure::ExitCode, "exit unknown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_base::Signal;
    use orrery_model::hooks::HookDecisionValue;

    const EVENT: HookEventName = HookEventName::ToolPre;

    fn exit(code: i32) -> ProcessExit {
        ProcessExit::code(code)
    }

    fn failure(outcome: HookExitOutcome) -> (HookCommandFailure, String) {
        let HookExitFailure { failure, message } = outcome.unwrap_err();
        (failure, message)
    }

    #[test]
    fn exit_0_with_nothing_or_a_continue_is_continue() {
        for stdout in ["", " \n\t", "{}", "\u{feff}{}", "\u{feff}"] {
            let outcome = hook_exit_outcome(EVENT, exit(0), stdout.as_bytes(), "");
            assert_eq!(outcome, Ok(HookDecisionObject::default()), "{stdout:?}");
        }
        let outcome = hook_exit_outcome(EVENT, exit(0), br#"{"decision":"continue"}"#, "");
        assert_eq!(outcome.unwrap().decision, Some(HookDecisionValue::Continue));
    }

    #[test]
    fn exit_0_with_anything_else_fails() {
        use HookCommandFailure::{DecisionInvalid, StdoutInvalid};
        let not_an_object = "stdout is not one JSON object";
        for (stdout, wanted, message) in [
            ("hello", StdoutInvalid, not_an_object),
            (
                "{\"decision\":\"deny\"}\n{\"decision\":\"deny\"}",
                StdoutInvalid,
                not_an_object,
            ),
            ("[{}]", StdoutInvalid, not_an_object),
            ("null", StdoutInvalid, not_an_object),
            ("\"deny\"", StdoutInvalid, not_an_object),
            (
                "{\"decision\":\"allow\"}",
                DecisionInvalid,
                "not a tool.pre decision: decision: Invalid option: expected one of \"continue\"|\"ask\"|\"deny\"",
            ),
            (
                "{\"extra\":1}",
                DecisionInvalid,
                "not a tool.pre decision: Unrecognized key: \"extra\"",
            ),
            (
                "{\"context\":\"x\"}",
                DecisionInvalid,
                "not a tool.pre decision: Unrecognized key: \"context\"",
            ),
            (
                &format!("{{\"x\":{}{}}}", "[".repeat(5_000), "]".repeat(5_000)),
                DecisionInvalid,
                "not a tool.pre decision: nested too deep",
            ),
            (
                &format!("{}{}", "[".repeat(5_000), "]".repeat(5_000)),
                StdoutInvalid,
                not_an_object,
            ),
        ] {
            let got = failure(hook_exit_outcome(EVENT, exit(0), stdout.as_bytes(), ""));
            assert_eq!(got, (wanted, message.to_owned()), "{stdout}");
        }
    }

    #[test]
    fn exit_0_with_invalid_utf8_or_over_the_bound_fails() {
        assert_eq!(
            failure(hook_exit_outcome(EVENT, exit(0), b"{\xff}", "")),
            (HookCommandFailure::StdoutInvalid, "stdout is not UTF-8".to_owned())
        );
        let mut stdout = b"{}".to_vec();
        stdout.resize(HOOK_LIMITS.stdout_bytes, b' ');
        assert!(hook_exit_outcome(EVENT, exit(0), &stdout, "").is_ok());
        stdout.push(b' ');
        assert_eq!(
            failure(hook_exit_outcome(EVENT, exit(0), &stdout, "")).0,
            HookCommandFailure::StdoutOverBound
        );
    }

    #[test]
    fn a_retry_needs_a_reason() {
        let outcome = hook_exit_outcome(HookEventName::StepCompleting, exit(0), br#"{"decision":"retry"}"#, "");
        assert_eq!(failure(outcome).0, HookCommandFailure::DecisionInvalid);
    }

    #[test]
    fn exit_2_is_the_strongest_decision_with_stderr_as_its_reason_and_stdout_unread() {
        use HookDecisionValue::{Block, Deny, Fail, Hold};
        for (event, decision) in [
            (HookEventName::ToolPre, Deny),
            (HookEventName::PermissionRequest, Deny),
            (HookEventName::RunAdmit, Block),
            (HookEventName::StepCompleting, Fail),
            (HookEventName::MemoryAdmitting, Hold),
        ] {
            let answer = |reason: Option<&str>| HookDecisionObject {
                decision: Some(decision),
                reason: reason.map(str::to_owned),
                ..HookDecisionObject::default()
            };
            assert_eq!(
                hook_exit_outcome(event, exit(2), b"not json", "why"),
                Ok(answer(Some("why")))
            );
            assert_eq!(hook_exit_outcome(event, exit(2), b"", ""), Ok(answer(None)));
        }
        assert_eq!(
            failure(hook_exit_outcome(HookEventName::RunFinished, exit(2), b"", "x")),
            (
                HookCommandFailure::ExitCode,
                "exit 2 on the observe event run.finished".to_owned()
            )
        );
    }

    #[test]
    fn any_other_exit_and_a_signal_fail_even_with_a_decision_on_stdout() {
        for code in [1, 3, 127, 255] {
            assert_eq!(
                failure(hook_exit_outcome(EVENT, exit(code), b"{}", "")),
                (HookCommandFailure::ExitCode, format!("exit {code}"))
            );
        }
        let signal = ProcessExit::signal(Signal::parse("SIGTERM").unwrap());
        assert_eq!(
            failure(hook_exit_outcome(EVENT, signal, b"{}", "")),
            (HookCommandFailure::Signal, "ended by SIGTERM".to_owned())
        );
        let unknown = ProcessExit {
            code: None,
            signal: None,
        };
        assert_eq!(
            failure(hook_exit_outcome(EVENT, unknown, b"{}", "")),
            (HookCommandFailure::ExitCode, "exit unknown".to_owned())
        );
    }
}
