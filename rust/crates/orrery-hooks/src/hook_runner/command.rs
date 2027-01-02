//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): run one
//! command hook once, on the daemon's host, and say what it decided.
//!
//! In order, every step inside the hook's timeout:
//!
//! 1. Refuse what cannot run as given: the flag off (an error), a timeout outside the event's bounds,
//!    an envelope that fails the contract's delivery-ready check (`check_deliverable_hook_bytes`:
//!    unredacted, content text or an absolute path in a summary, over its byte bound, not
//!    canonical) or is for another hook, event or delivery, a command line `hook_command_line`
//!    refuses, a host without a containment (`hook_containment`: a pid namespace or a cgroup v2
//!    leaf on Linux, a Job Object on Windows; anything else is refused, with a fixed code).
//! 2. Wait for a daemon-wide slot ([`HookProcessSlots`]).
//! 3. Check the pinned program's bytes against its trusted digest.
//! 4. Read the hook's secret references (`resolve_hook_secret_env`), after one use check.
//! 5. Make a fresh owner-only scratch directory; build the allow-listed environment.
//! 6. Start the program inside its containment (it runs nothing before it is inside), write the
//!    envelope to stdin and close it.
//! 7. Wait until the program has exited and its output is over, then ask the containment whether
//!    anything of the hook's is still running. Something found is a failure (`left-running`),
//!    looked for as soon as the program exits, and everything of the hook's is ended. At the
//!    timeout, at the caller's signal, or as soon as stdout passes 64 KiB, the same end
//!    (`cgroup.kill`, or the end of the pid namespace or of the job). The hook's own decision is read
//!    only after the exit, the end of its output and the containment's word that nothing of it runs;
//!    that word is `completion: verified` from the pid namespace, `observed` with `assurance: job` from
//!    the Job Object, and only `observed` from a cgroup leaf, whose descendants may leave it
//!    (`completion.rs`, with the reason in `completion_reason`). An end Orrery stopped and did not see
//!    is `completion: unknown`.
//! 8. Remove the scratch directory unless the completion is `unknown` (it is then kept, since
//!    something may still be using it); give the slot back.
//!
//! The result's `decision` is what this run would count as at its event: the hook's own decision
//! when it gave one, else `hook_failure_decision(event, on_failure)`. A dispatcher takes a result only
//! through `require_accepted_completion`.

use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::child_process::end_stdin;
use orrery_base::node_path::win32;
use orrery_base::{
    AbortSignal, ErrorCode, OrreryError, ProcessExit, Promise, Resolver, Result, Signal, finish, process_env,
};
use orrery_core::features::feature_enabled;
use orrery_core::hooks::{HookPathRules, check_deliverable_hook_bytes};
use orrery_model::hooks::{
    EnvValue, HOOK_LIMITS, HOOKS_FLAG, HOOKS_OFF_MESSAGE, HookDecisionObject, HookDecisionValue, HookOnFailure,
    HookShell, hook_failure_decision, hook_timeout_seconds,
};
use orrery_model::redact::SecretNeedles;
use orrery_model::{HookAssurance, HookEventName};
use tokio::time::Instant;

use super::capture::{STDERR_HEAD_BYTES, capture_head, capture_stdout, stderr_reason};
use super::command_line::{HookCommandLine, HookCommandLineInput, HookCommandRefused, hook_command_line};
use super::completion::HookCompletion;
use super::containment::{
    HookContainment, HookContainmentChoice, HookContainmentKind, HookContainmentRefusalCode, HookLaunch,
    HookLaunchSettled, hook_containment,
};
use super::environment::{HookEnv, HookEnvironmentContext, hook_environment};
use super::outcome::{HookCommandFailure, HookExitFailure, HookExitOutcome, hook_exit_outcome};
use super::pinned_program::{PinnedHookProgram, pinned_program_matches};
use super::scratch::{make_hook_scratch, remove_hook_scratch};
use super::secret_env::{HookSecrets, resolve_hook_secret_env};
use super::slots::HookProcessSlots;

/// The run and step a delivery is for, when it has them.
#[derive(Debug, Clone, Default)]
pub struct HookCommandRun {
    pub id: String,
    pub step_run_id: Option<String>,
    pub workspace_dir: Option<String>,
}

/// One delivery of one command hook, resolved by the dispatcher.
#[derive(Debug, Clone)]
pub struct HookCommandRequest {
    pub hook_id: String,
    pub event: HookEventName,
    pub delivery_id: String,
    /// The definition's `onFailure`; only gates other than `tool.pre` and `permission.request` read it.
    pub on_failure: Option<HookOnFailure>,
    /// The trust store's pinned copy and its trusted digest (#1934).
    pub program: PinnedHookProgram,
    /// The interpreter's absolute path, or with `shell` the shell's, as resolved when the hook was trusted.
    pub interpreter: Option<String>,
    pub shell: Option<HookShell>,
    /// Literal arguments, `${ORRERY_HOOKS_DIR}` and `${ORRERY_CONFIG_DIR}` already resolved.
    pub args: Vec<String>,
    /// The definition's `env`: literals and secret references.
    pub env: IndexMap<String, EnvValue>,
    /// The envelope as the builder serialized it (#1936): one JSON document, written to stdin as is,
    /// once it passes the delivery-ready check again and names this hook, event and delivery.
    pub envelope: Vec<u8>,
    /// Whole seconds, within the event's bound; the definition's or the event's default.
    pub timeout_seconds: i64,
    pub run: Option<HookCommandRun>,
}

#[derive(Clone)]
pub struct HookRunnerOptions {
    /// The daemon's process limit, shared by every run.
    pub slots: HookProcessSlots,
    /// How `env`'s secret references are checked and read. Without it none is delivered.
    pub secrets: Option<HookSecrets>,
    /// Values to redact from kept stderr and the decision's text, beside the secrets read here.
    pub redact: Vec<String>,
    /// Stops the run (the daemon stopping); counts as a failure.
    pub signal: Option<AbortSignal>,
    /// Where scratch directories are made; the daemon's temporary directory by default.
    pub scratch_root: Option<String>,
    /// The route to run in, or the refusal. This daemon's own (`hook_containment`) by default; tests
    /// name one.
    pub containment: Option<HookContainmentChoice>,
}

impl HookRunnerOptions {
    pub fn new(slots: HookProcessSlots) -> Self {
        HookRunnerOptions {
            slots,
            secrets: None,
            redact: Vec::new(),
            signal: None,
            scratch_root: None,
            containment: None,
        }
    }
}

orrery_schema::string_enum! {
    /// What the hook answered: `ok` (`continue`) and `blocked` (a decision stricter than `continue`)
    /// are its own answer; `failed` and `timeout` count as the failure decision. Says nothing about
    /// whether what it started has ended: that is [`HookCompletion`].
    pub enum HookCommandOutcome {
        Ok = "ok",
        Blocked = "blocked",
        Failed = "failed",
        Timeout = "timeout",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCommandResult {
    pub outcome: HookCommandOutcome,
    /// What this run would count as at its event, once `require_accepted_completion` passes it.
    pub decision: HookDecisionValue,
    /// The hook's reason (or its exit-2 stderr), redacted. Absent on a failure.
    pub reason: Option<String>,
    /// `prompt.pre` only: the context the hook returned, redacted.
    pub context: Option<String>,
    /// `permission.request` only: the note the hook returned, redacted.
    pub note: Option<String>,
    pub failure: Option<HookCommandFailure>,
    /// Why it failed, in Orrery's words; never stdout.
    pub message: Option<String>,
    /// The program's own exit, when it was observed.
    pub exit_code: Option<i32>,
    pub signal: Option<Signal>,
    /// What is known of the end of everything the hook started (`completion.rs`). Where it is
    /// `unknown`, the scratch directory is kept.
    pub completion: HookCompletion,
    /// With `completion: observed`: why the end was only observed, in the route's words.
    pub completion_reason: Option<&'static str>,
    /// With `completion: observed`: `job` when Windows showed the hook's Job Object empty and its pipes
    /// closed.
    pub assurance: Option<HookAssurance>,
    /// The route the hook ran in, once one was chosen.
    pub containment: Option<HookContainmentKind>,
    /// Why it was refused before anything started, when that was for want of a containment.
    pub refusal: Option<HookContainmentRefusalCode>,
    /// The first 2,000 characters of stderr, redacted.
    pub stderr: String,
    pub scratch_removed: bool,
    pub duration_ms: i64,
}

impl HookCommandResult {
    pub fn new(outcome: HookCommandOutcome, decision: HookDecisionValue, completion: HookCompletion) -> Self {
        HookCommandResult {
            outcome,
            decision,
            reason: None,
            context: None,
            note: None,
            failure: None,
            message: None,
            exit_code: None,
            signal: None,
            completion,
            completion_reason: None,
            assurance: None,
            containment: None,
            refusal: None,
            stderr: String::new(),
            scratch_removed: true,
            duration_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Timeout,
    Cancelled,
    Over,
    LeftRunning,
}

/// Run `request` once. An error only when the `hooks` flag is off or Orrery's own scratch directory
/// cannot be made; every other problem is a result. The run goes on to its end if the caller stops
/// waiting: `options.signal` is what stops it.
pub async fn run_hook_command(request: HookCommandRequest, options: HookRunnerOptions) -> Result<HookCommandResult> {
    if !feature_enabled(HOOKS_FLAG) {
        return Err(OrreryError::new(ErrorCode::NotSupported, HOOKS_OFF_MESSAGE));
    }
    finish(async move {
        let mut run = Run {
            started: Instant::now(),
            needles: options.redact.clone(),
            stderr: String::new(),
            scratch_removed: true,
            exit: ProcessExit {
                code: None,
                signal: None,
            },
            completion: HookCompletion::NotStarted,
            route: None,
            refusal: None,
            request,
            options,
        };
        let outcome = run.run().await?;
        Ok(run.finish(outcome))
    })
    .await
}

fn failed<T>(failure: HookCommandFailure, message: impl Into<String>) -> std::result::Result<T, HookExitFailure> {
    Err(HookExitFailure {
        failure,
        message: message.into(),
    })
}

fn refused<T>(HookCommandRefused(message): HookCommandRefused) -> std::result::Result<T, HookExitFailure> {
    failed(HookCommandFailure::Refused, message)
}

/// `cmd`'s path on this machine, for `shell: cmd`.
fn com_spec(env: &HookEnv) -> Option<String> {
    let set = |name: &str| {
        env.iter()
            .find(|(key, value)| (*key == name || cfg!(windows) && key.eq_ignore_ascii_case(name)) && !value.is_empty())
    };
    set("ComSpec")
        .map(|(_, path)| path.clone())
        .or_else(|| set("SystemRoot").map(|(_, root)| win32::join(&[root, "System32", "cmd.exe"])))
}

struct Run {
    started: Instant,
    needles: Vec<String>,
    stderr: String,
    scratch_removed: bool,
    exit: ProcessExit,
    completion: HookCompletion,
    /// The route, once the run is past the containment check.
    route: Option<Rc<dyn HookContainment>>,
    refusal: Option<HookContainmentRefusalCode>,
    request: HookCommandRequest,
    options: HookRunnerOptions,
}

/// When the run has to stop, and why.
struct Stopping {
    /// Aborted at the timeout or by the caller's signal.
    signal: AbortSignal,
    caller: Option<AbortSignal>,
    timeout_seconds: i64,
}

impl Stopping {
    fn reason(&self) -> Stop {
        if self.caller.as_ref().is_some_and(AbortSignal::aborted) {
            Stop::Cancelled
        } else {
            Stop::Timeout
        }
    }

    fn failure<T>(&self, stop: Stop, place: &str) -> std::result::Result<T, HookExitFailure> {
        match stop {
            Stop::Cancelled => failed(HookCommandFailure::Cancelled, format!("cancelled {place}")),
            Stop::Timeout => failed(
                HookCommandFailure::Timeout,
                format!("did not finish within {} s ({place})", self.timeout_seconds),
            ),
            Stop::LeftRunning => failed(
                HookCommandFailure::LeftRunning,
                format!("a process it started was still running after it exited ({place})"),
            ),
            Stop::Over => failed(HookCommandFailure::StdoutOverBound, "stdout is over 64 KiB"),
        }
    }
}

impl Run {
    fn finish(self, outcome: HookExitOutcome) -> HookCommandResult {
        let observed_in = self
            .route
            .as_ref()
            .filter(|_| self.completion == HookCompletion::Observed);
        let common = HookCommandResult {
            exit_code: self.exit.code,
            signal: self.exit.signal,
            completion_reason: observed_in.and_then(|route| route.completion_reason()),
            assurance: observed_in.and_then(|route| route.assurance()),
            containment: self.route.as_ref().map(|route| route.kind()),
            refusal: self.refusal,
            stderr: self.stderr,
            scratch_removed: self.scratch_removed,
            duration_ms: (self.started.elapsed().as_secs_f64() * 1000.0).round() as i64,
            ..HookCommandResult::new(
                HookCommandOutcome::Failed,
                hook_failure_decision(self.request.event, self.request.on_failure),
                self.completion,
            )
        };
        match outcome {
            Err(HookExitFailure { failure, message }) => HookCommandResult {
                outcome: match failure {
                    HookCommandFailure::Timeout => HookCommandOutcome::Timeout,
                    _ => HookCommandOutcome::Failed,
                },
                failure: Some(failure),
                message: Some(message),
                ..common
            },
            Ok(HookDecisionObject {
                decision,
                reason,
                context,
                note,
            }) => {
                let needles = SecretNeedles::new(&self.needles);
                let redacted = |text: Option<String>| text.map(|text| needles.text(&text).into_owned());
                let decision = decision.unwrap_or(HookDecisionValue::Continue);
                HookCommandResult {
                    outcome: match decision {
                        HookDecisionValue::Continue => HookCommandOutcome::Ok,
                        _ => HookCommandOutcome::Blocked,
                    },
                    decision,
                    reason: redacted(reason),
                    context: redacted(context),
                    note: redacted(note),
                    ..common
                }
            }
        }
    }

    async fn run(&mut self) -> Result<HookExitOutcome> {
        let request = &self.request;
        // 1. What cannot run as given.
        let max = hook_timeout_seconds(request.event).max;
        if request.timeout_seconds < 1 || request.timeout_seconds > max {
            return Ok(failed(
                HookCommandFailure::Refused,
                format!("the timeout is whole seconds from 1 to {max} for {}", request.event),
            ));
        }
        let deliverable = match check_deliverable_hook_bytes(request.envelope.clone()) {
            Ok(deliverable) => deliverable,
            Err(problems) => {
                return Ok(failed(
                    HookCommandFailure::Refused,
                    format!("the envelope is not deliverable: {}", problems.join("; ")),
                ));
            }
        };
        let envelope = &deliverable.envelope;
        if envelope["hookId"] != request.hook_id.as_str()
            || envelope["event"] != request.event.as_str()
            || envelope["deliveryId"] != request.delivery_id.as_str()
        {
            return Ok(failed(
                HookCommandFailure::Refused,
                "the envelope is for another hook, event or delivery",
            ));
        }
        let base: HookEnv = process_env().into_iter().collect();
        let platform = HookPathRules::default().flavour;
        let line = match hook_command_line(&HookCommandLineInput {
            program: request.program.path.clone(),
            interpreter: request.interpreter.clone(),
            shell: request.shell,
            args: request.args.clone(),
            platform,
            com_spec: com_spec(&base),
        }) {
            Ok(line) => line,
            Err(refusal) => return Ok(refused(refusal)),
        };
        let chosen = match &self.options.containment {
            Some(chosen) => chosen.clone(),
            None => hook_containment().await,
        };
        let route = match chosen {
            Ok(route) => route,
            Err(refusal) => {
                self.refusal = Some(refusal.code);
                return Ok(failed(HookCommandFailure::Refused, refusal.message));
            }
        };
        self.route = Some(route.clone());

        let deadline = AbortSignal::timeout(Duration::from_secs(request.timeout_seconds.unsigned_abs()));
        let stopping = Stopping {
            signal: AbortSignal::any(std::iter::once(&deadline).chain(&self.options.signal)),
            caller: self.options.signal.clone(),
            timeout_seconds: request.timeout_seconds,
        };
        // 2. A slot.
        let Ok(slot) = self.options.slots.acquire(&stopping.signal, request.event).await else {
            return Ok(stopping.failure(stopping.reason(), "while waiting for a process slot"));
        };
        let outcome = self.run_in_slot(&*route, line, &base, &stopping).await;
        slot.release();
        outcome
    }

    async fn run_in_slot(
        &mut self,
        route: &dyn HookContainment,
        line: HookCommandLine,
        base: &HookEnv,
        stopping: &Stopping,
    ) -> Result<HookExitOutcome> {
        let request = &self.request;
        // 3. The pinned program.
        if !pinned_program_matches(&request.program).await {
            return Ok(failed(
                HookCommandFailure::Refused,
                "the pinned program's bytes do not match the digest it was trusted with",
            ));
        }
        if stopping.signal.aborted() {
            return Ok(stopping.failure(stopping.reason(), "before starting"));
        }
        // 4. Secrets.
        let secrets = self.options.secrets.as_ref();
        let resolved =
            match resolve_hook_secret_env(&request.env, &request.hook_id, &request.delivery_id, secrets).await {
                Ok(resolved) => resolved,
                Err(unavailable) => return Ok(failed(HookCommandFailure::Secret, unavailable.to_string())),
            };
        self.needles.extend(resolved.values);
        if stopping.signal.aborted() {
            return Ok(stopping.failure(stopping.reason(), "before starting"));
        }
        // 5. Scratch and environment.
        let root = self.options.scratch_root.clone();
        let scratch = make_hook_scratch(&root.unwrap_or_else(orrery_sys::os::tmpdir)).await?;
        let run = request.run.as_ref();
        let env = hook_environment(
            base,
            HookPathRules::default().flavour,
            &HookEnvironmentContext {
                event: request.event,
                hook_id: request.hook_id.clone(),
                delivery_id: request.delivery_id.clone(),
                run_id: run.map(|run| run.id.clone()),
                step_run_id: run.and_then(|run| run.step_run_id.clone()),
                workspace_dir: run.and_then(|run| run.workspace_dir.clone()),
                scratch: scratch.clone(),
            },
            &resolved.env,
        );
        let outcome = match env {
            Err(refusal) => refused(refusal),
            // 6 and 7.
            Ok(env) => {
                let launch = route.launch(&line, &scratch, &env);
                let control = launch.control.clone();
                let outcome = self.watch(launch, stopping).await;
                control.dispose().await;
                outcome
            }
        };
        // 8. Not while something of the hook's may still be using it.
        self.scratch_removed = self.completion != HookCompletion::Unknown && remove_hook_scratch(&scratch).await;
        Ok(outcome)
    }

    async fn watch(&mut self, launch: HookLaunch, stopping: &Stopping) -> HookExitOutcome {
        let HookLaunch {
            stdio,
            settled,
            control,
        } = launch;
        let Some(stdio) = stdio else {
            let (completion, reason) = match settled.await {
                HookLaunchSettled::NotStarted { completion, reason } => (completion, reason),
                _ => (HookCompletion::Unknown, "no process".to_owned()),
            };
            self.completion = completion;
            return failed(HookCommandFailure::Spawn, format!("could not start: {reason}"));
        };
        let (stopped, stop): (Promise<Stop>, Resolver<Stop>) = Promise::with_resolver();
        let (over, aborted) = (stop.clone(), stop.clone());
        let out = capture_stdout(stdio.stdout, HOOK_LIMITS.stdout_bytes, move || over.resolve(Stop::Over));
        let err = capture_head(stdio.stderr, STDERR_HEAD_BYTES);
        let _on_abort = stopping.signal.on_abort({
            let caller = stopping.caller.clone();
            move |_| {
                let cancelled = caller.as_ref().is_some_and(AbortSignal::aborted);
                stop.resolve(if cancelled { Stop::Cancelled } else { Stop::Timeout });
            }
        });
        // One that came before the listener, while the scratch directory was made, calls nothing.
        if stopping.signal.aborted() {
            aborted.resolve(stopping.reason());
        }
        // A program that exits without reading its stdin closes the pipe; that is its answer.
        end_stdin(Some(stdio.stdin), self.request.envelope.clone());
        let first = tokio::select! {
            biased;
            end = settled => Ok(end),
            stop = stopped => Err(stop),
        };
        let (stop, place) = match first {
            Ok(HookLaunchSettled::NotStarted { reason, completion }) => {
                self.completion = completion;
                out.destroy();
                err.destroy();
                return failed(HookCommandFailure::Spawn, format!("could not start: {reason}"));
            }
            Ok(HookLaunchSettled::Ended { completion }) => {
                // The program exited, its output is over and its containment showed nothing of it running.
                self.exit = control.exit();
                self.completion = completion;
                self.stderr = stderr_reason(&err.bytes(), &self.needles);
                if out.over() {
                    return failed(HookCommandFailure::StdoutOverBound, "stdout is over 64 KiB");
                }
                return hook_exit_outcome(self.request.event, self.exit, &out.bytes(), &self.stderr);
            }
            Ok(HookLaunchSettled::Left) => (Stop::LeftRunning, "found when it exited"),
            Err(stop) => (stop, "the process tree was stopped"),
        };
        self.completion = control.stop().await;
        if self.completion == HookCompletion::Unknown {
            out.destroy();
            err.destroy();
        }
        self.exit = control.exit();
        self.stderr = stderr_reason(&err.bytes(), &self.needles);
        stopping.failure(stop, place)
    }
}
