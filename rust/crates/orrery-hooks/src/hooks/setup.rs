//! What running any hook needs, whether a delivery (`dispatcher`), a gate (`gate_hooks`,
//! `gate_hooks_completion`, `tool_gate`) or a test (`test_run`) asks. The daemon makes one and
//! gives it to each. The steps they share are here too: the envelope's bytes and the command
//! runner's request.

use std::rc::Rc;

use orrery_base::{LocalBoxFuture, Result, finish};
use orrery_core::hooks::{
    DeclaredHook, HookCommandVariables, HookEventName, HookOnFailure, HookPathRules, HookRefusedRoot, NativeRealPath,
    RealPathOf, expand_hook_word, hook_timeout_seconds,
};
use orrery_store::HookFailureReason;

use super::envelope::{
    HookEnvelopeContext, HookEnvelopeDaemon, HookEnvelopeDelivery, HookEnvelopeHook, HookEnvelopeResult,
    HookEnvelopeScope, build_hook_envelope,
};
use super::http::{HookHttpSettings, HookTrustReader};
use super::launch::HookLaunched;
use super::tools::{HookMcpSettings, HookOrrerySettings};
use crate::hook_runner::{
    HookCommandRequest, HookCommandResult, HookCommandRun, HookProcessSlots, HookRunnerOptions, HookSecrets,
    run_hook_command,
};
use crate::lifecycle::{LifecycleEvent, RawLifecycleEvent};

/// The runner command hooks are launched with: `run_hook_command`, or a test's.
pub type HookCommandRunner =
    Rc<dyn Fn(HookCommandRequest, HookRunnerOptions) -> LocalBoxFuture<'static, Result<HookCommandResult>>>;

/// Every directory agents can write now for the event's run: the configuration's roots and those of
/// every live session, directories a session added included. Asked at every launch.
pub type HookWritableRoots = Rc<dyn Fn(RawLifecycleEvent) -> LocalBoxFuture<'static, Result<Vec<HookRefusedRoot>>>>;

/// What the daemon gives every hook it runs.
#[derive(Clone)]
pub struct HookSetup {
    pub trust: Rc<dyn HookTrustReader>,
    pub daemon: HookEnvelopeDaemon,
    /// The workspace's root, absolute: on the daemon's host, unless `remote_paths`.
    pub workspace_root: String,
    /// The events' paths and `workspace_root` are on another host than the daemon's (#1947: an agent on
    /// an SSH host). A command hook, which runs here, is then given no workspace directory.
    pub remote_paths: bool,
    pub slots: HookProcessSlots,
    pub secrets: Option<HookSecrets>,
    pub runner: Option<HookCommandRunner>,
    /// How `http` hooks are posted (#1942): the runner and trust anchors.
    pub http: Option<HookHttpSettings>,
    /// How `mcp` hooks are called (#1943): the trusting principal's grant check and the transport.
    pub mcp: Option<HookMcpSettings>,
    /// How `orrery` hooks are called (#1943): the daemon's executor, which makes the call as the
    /// trusting principal with `via: { hook, delivery }`.
    pub orrery: Option<HookOrrerySettings>,
    /// This platform's by default.
    pub rules: Option<HookPathRules>,
    /// The operating system's by default.
    pub real_path_of: Option<Rc<dyn RealPathOf>>,
}

impl HookSetup {
    pub fn new(
        trust: Rc<dyn HookTrustReader>,
        daemon: HookEnvelopeDaemon,
        workspace_root: impl Into<String>,
        slots: HookProcessSlots,
    ) -> Self {
        HookSetup {
            trust,
            daemon,
            workspace_root: workspace_root.into(),
            remote_paths: false,
            slots,
            secrets: None,
            runner: None,
            http: None,
            mcp: None,
            orrery: None,
            rules: None,
            real_path_of: None,
        }
    }

    pub(super) fn rules(&self) -> HookPathRules {
        self.rules.unwrap_or_default()
    }

    pub(super) fn real_path_of(&self) -> &dyn RealPathOf {
        self.real_path_of.as_deref().unwrap_or(&NativeRealPath)
    }

    /// The envelope `hook` receives for `event`, or the fixed code of why it receives none.
    pub(super) fn envelope(
        &self,
        hook: &DeclaredHook,
        event: &LifecycleEvent,
        delivery: HookEnvelopeDelivery,
        run: Option<HookEnvelopeScope>,
    ) -> std::result::Result<Vec<u8>, HookFailureReason> {
        let context = HookEnvelopeContext {
            hook: HookEnvelopeHook {
                id: hook.definition.id.clone(),
                payload: hook.definition.payload,
            },
            delivery,
            daemon: self.daemon.clone(),
            workspace_root: self.workspace_root.clone(),
            remote_paths: self.remote_paths,
            run,
        };
        match build_hook_envelope(event, &context) {
            Ok(HookEnvelopeResult::Built(built)) => Ok(built.bytes),
            Ok(HookEnvelopeResult::TooLarge { .. }) => Err(HookFailureReason::EnvelopeTooLarge),
            Err(_) => Err(HookFailureReason::ContextUnavailable),
        }
    }

    /// The runner's request for `hook`'s command, which `launched` says may run now.
    pub(super) fn command_request(&self, hook: &DeclaredHook, run: HookCommandLaunch<'_>) -> HookCommandRequest {
        let event = run.event;
        HookCommandRequest {
            hook_id: hook.definition.id.clone(),
            event: event.name,
            delivery_id: run.delivery_id,
            on_failure: run.on_failure,
            program: run.launched.program,
            interpreter: run.launched.interpreter,
            shell: hook.definition.command.as_ref().and_then(|command| command.shell),
            args: run.args,
            env: hook.definition.env.clone().unwrap_or_default(),
            envelope: run.envelope,
            timeout_seconds: hook_seconds(hook, event.name),
            run: event.run_id.clone().map(|id| HookCommandRun {
                id,
                step_run_id: event.step_run_id.clone(),
                // Only a workspace on this host: a hook never sees the agent host's paths (#1947).
                workspace_dir: (!self.remote_paths).then(|| self.workspace_root.clone()),
            }),
        }
    }

    /// Run `request`. It goes on to its end if the caller stops waiting.
    pub(super) async fn run_command(
        &self,
        request: HookCommandRequest,
        options: HookRunnerOptions,
    ) -> Result<HookCommandResult> {
        let options = HookRunnerOptions {
            secrets: self.secrets.clone(),
            ..options
        };
        match &self.runner {
            Some(runner) => finish(runner(request, options)).await,
            None => run_hook_command(request, options).await,
        }
    }
}

/// One launch of a command hook.
pub(super) struct HookCommandLaunch<'a> {
    pub event: &'a LifecycleEvent,
    pub delivery_id: String,
    pub launched: HookLaunched,
    pub args: Vec<String>,
    pub envelope: Vec<u8>,
    /// Only a gate reads it.
    pub on_failure: Option<HookOnFailure>,
}

/// The command's arguments, `${ORRERY_HOOKS_DIR}` and `${ORRERY_CONFIG_DIR}` resolved.
pub(super) fn command_args(hook: &DeclaredHook, variables: &HookCommandVariables) -> Result<Vec<String>> {
    let command = hook.definition.command.as_ref();
    let words = command.and_then(|command| command.args.as_deref()).unwrap_or_default();
    words.iter().map(|word| expand_hook_word(word, variables)).collect()
}

/// The hook's own timeout, or its event's default.
pub(super) fn hook_seconds(hook: &DeclaredHook, event: HookEventName) -> i64 {
    hook.definition
        .timeout
        .unwrap_or_else(|| hook_timeout_seconds(event).default)
}
