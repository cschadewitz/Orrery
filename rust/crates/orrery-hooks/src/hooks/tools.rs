//! Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): what the
//! dispatcher and the gates share for the two tool handlers.
//!
//! - **Input.** The delivery's envelope is built by `build_hook_envelope` only (redacted, bounded), and
//!   the hook's fixed template takes whole envelope fields from it (`resolve_hook_template`). Nothing
//!   is interpolated into a string.
//! - **Trust** (`bind_hook_trust`): `HookTrustStore::check` afresh at every call, bound to the grant it
//!   saw: `confirm_trust`, called synchronously as the last thing before the call with no await in
//!   between, reads the hook's record again and calls nothing unless it is that very grant. A
//!   revocation, a re-trust or a missing record is `untrusted` with nothing called (`sent: no`).
//!   The principal the call is made as is the one recorded as granting that trust.
//! - **`mcp`.** Before the call the trusting principal's grant of the server is asked afresh
//!   (`HookMcpSettings::grant`, which a daemon decides and audits as `capability.use`); a refusal is
//!   `server-not-granted` and nothing is called. The grant it gives is re-checked synchronously beside
//!   the trust, immediately before the call, and by the transport again before the tool call leaves
//!   (`HookMcpCall::confirm`). Observe deliveries record their intent in the effect outbox before the
//!   call (`HookMcpEffects`) and exactly one outcome after.
//! - **`orrery`.** Only a read tool, or `cancel_run` (and `pause`, once the registry has it) on the
//!   run that triggered the hook (`hook_orrery_tool_kind`). A `runId` argument that is not the
//!   triggering run is `run-not-allowed`; a run tool is always given the triggering run. The call is
//!   made through `HookOrrerySettings::execute` as the trusting principal with `via: { hook,
//!   delivery }`, which the daemon carries onto the actor of every event and audit record the call
//!   writes; `execute` calls `confirm` (the trust binding) synchronously as the last thing before the
//!   operation's handler. No effect outbox: a read has no effect, and a run tool's only effect is
//!   on Orrery's own run, recorded in its log by the call itself; a redelivery after a crash repeats
//!   it under the same delivery id, and cancelling a run that is already cancelled changes nothing.
//! - **What is kept.** Fixed codes, sizes and durations. Never the arguments, the tool's output or an
//!   error's message: a tool's answer is measured and dropped. At a gate, a tool hook's answer is
//!   never read as a decision: a call that succeeded is `continue`, anything else is the hook's
//!   failure, which its event counts as its failure decision. So a tool hook only ever tightens.

use std::any::Any;
use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{
    AbortController, AbortSignal, Json, JsonObject, LocalBoxFuture, OrreryError, Result, Timeout, json, spawn,
};
use orrery_core::hooks::{
    DeclaredHook, HOOK_LIMITS, HookCommandVariables, HookDecisionObject, HookDecisionValue, HookEventName,
    HookOrreryToolKind, canonical_hook_json, hook_orrery_tool_kind, hook_timeout_seconds, resolve_hook_template,
};
use orrery_js::{json, string};
use orrery_model::{
    HookMcpEffectIntent, HookMcpEffectOutcome, HookMcpEffectOutcomeOutcome, HookMcpEffectOutcomeReason, HookVia,
};
use orrery_store::{HookFailureReason, HookMcpEffectOutbox, HookMcpEffectView, HookSkipReason, hook_outbox_id};
use orrery_sys::crypto::sha256_hex;
use tokio::time::Instant;

use super::envelope::{HookEnvelopeDelivery, HookEnvelopeScope};
use super::http::{
    EffectWrites, HookBoundLaunch, HookEffectAttempt, HookEffectWriteOptions, HookGateAnswer, HookGateAsk,
    HookTrustReader, bind_hook_trust, size,
};
use super::launch::HookLaunchRefused;
use super::setup::HookSetup;
use crate::hook_runner::{HookHttpSent, HookHttpTrustConfirmation, HookMcpAnswer};
use crate::lifecycle::LifecycleEvent;

/// Attached to an error by a transport or executor that knows the call never left: nothing was called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookToolNotSent;

/// The error of a call that never left.
pub fn hook_tool_not_sent() -> OrreryError {
    OrreryError::plain("the tool was not called").attach(HookToolNotSent)
}

fn never_left(error: &OrreryError) -> bool {
    error.attached::<HookToolNotSent>().is_some()
}

orrery_schema::string_enum! {
    /// Why an `mcp` or `orrery` hook failed, by fixed code: `HOOK_TOOL_FAILURES`, where each is explained.
    pub enum HookToolFailure {
        Refused = "refused",
        TemplateFieldMissing = "template-field-missing",
        ServerNotGranted = "server-not-granted",
        ToolNotAllowed = "tool-not-allowed",
        RunNotAllowed = "run-not-allowed",
        IntentUnrecorded = "intent-unrecorded",
        Untrusted = "untrusted",
        Connect = "connect",
        Forbidden = "forbidden",
        ToolError = "tool-error",
        Timeout = "timeout",
        Cancelled = "cancelled",
        ConnectionLost = "connection-lost",
        ResponseOverBound = "response-over-bound",
    }
}

/// Whether a grant that was given still stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookGrantStands {
    Yes,
    No,
    /// What it was decided from has changed (the active configuration, the directories agents can
    /// write): nothing is called, and a later attempt decides afresh, so it is `connect` rather than a
    /// final refusal.
    Stale,
}

/// A grant that was given: how to ask again synchronously, and what the daemon prepared under it for
/// its own [`HookMcpSettings::call`].
#[derive(Clone)]
pub struct HookGrantHeld {
    pub still: Rc<dyn Fn() -> HookGrantStands>,
    pub prepared: Rc<dyn Any>,
}

/// The trusting principal's grant of one server, as it stands now.
#[derive(Clone)]
pub enum HookToolGrant {
    Granted(HookGrantHeld),
    /// `server-not-granted`.
    NotGranted,
    /// `refused`: the server is one that no hook may start (a program agents can write).
    Refused,
}

/// One use of a server to decide: whose, which, and for what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookMcpUse {
    pub principal_id: String,
    pub server: String,
    pub hook_ref: String,
    pub delivery_id: String,
    pub event: HookEventName,
    /// The digest of the server's definition the hook's trust covers; another definition is refused.
    pub server_definition: Option<String>,
    /// The run the event belongs to; absent outside a run.
    pub run_id: Option<String>,
}

/// One `mcp` call, as a transport makes it.
#[derive(Clone)]
pub struct HookMcpCall {
    pub server: String,
    pub tool: String,
    pub arguments: JsonObject,
    /// The principal the server is used as: the one that trusted the hook.
    pub principal_id: String,
    pub hook_ref: String,
    pub delivery_id: String,
    /// The very grant this call was decided under ([`HookMcpSettings::grant`]'s answer).
    pub grant: HookGrantHeld,
    /// The hook's trust and the grant, together and synchronous. A transport that has to do anything
    /// first (start the server, open a connection) asks it again as the last thing before the tool
    /// call leaves, and fails with [`hook_tool_not_sent`] unless it is `true`.
    pub confirm: Rc<dyn Fn() -> bool>,
    pub signal: AbortSignal,
}

/// What the daemon gives `mcp` hooks (`hook_mcp_serve` in `serve`).
#[derive(Clone)]
pub struct HookMcpSettings {
    /// Whether the principal holds a current grant (`capabilities.use`, a grant naming the server) of
    /// the server. Decided afresh, and audited, by the daemon; an error is a refusal.
    pub grant: Rc<dyn Fn(HookMcpUse) -> LocalBoxFuture<'static, Result<HookToolGrant>>>,
    /// Call the tool. Fail with `hook_tool_not_sent` when nothing reached the server.
    pub call: Rc<dyn Fn(HookMcpCall) -> LocalBoxFuture<'static, Result<HookMcpAnswer>>>,
}

/// The daemon an envelope names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookOrreryTarget {
    pub workspace_id: String,
    pub instance_id: String,
}

/// One `orrery` call, as the daemon's executor makes it.
#[derive(Clone)]
pub struct HookOrreryCall {
    /// The principal the call is made as: the one that trusted the hook.
    pub principal_id: String,
    pub tool: String,
    pub kind: HookOrreryToolKind,
    pub arguments: JsonObject,
    /// The daemon the envelope names; the executor adds it as `target` where the tool takes one.
    pub target: HookOrreryTarget,
    /// The run that triggered the hook, if any. A run tool acts on it and no other.
    pub run_id: Option<String>,
    pub via: HookVia,
    /// The trust binding: the executor calls it synchronously as the last thing before the
    /// operation's handler and calls nothing unless it is `true`.
    pub confirm: Rc<dyn Fn() -> bool>,
    pub signal: AbortSignal,
}

/// What the executor says: the answer (measured and dropped), or why it refused, and whether anything ran.
#[derive(Debug, Clone, PartialEq)]
pub enum HookOrreryAnswer {
    Answered {
        result: Json,
    },
    Refused {
        /// `forbidden`, `tool-error`, `untrusted`, `run-not-allowed` or `tool-not-allowed`.
        code: HookToolFailure,
        /// `no` when the operation's handler never ran, else `unknown`.
        sent: HookHttpSent,
    },
}

/// What the daemon gives `orrery` hooks (`hook_operator_execute`).
#[derive(Clone)]
pub struct HookOrrerySettings {
    pub execute: Rc<dyn Fn(HookOrreryCall) -> LocalBoxFuture<'static, Result<HookOrreryAnswer>>>,
}

orrery_schema::string_enum! {
    pub enum HookToolOutcome {
        Ok = "ok",
        Failed = "failed",
        Timeout = "timeout",
    }
}

/// How one tool call ended. Fixed codes and sizes only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookToolResult {
    pub outcome: HookToolOutcome,
    pub failure: Option<HookToolFailure>,
    /// What the server or the daemon's handler may have seen.
    pub sent: HookHttpSent,
    /// The answer's size (its JSON), when one came; never the answer.
    pub response_bytes: Option<usize>,
    pub duration_ms: i64,
}

/// The template's input for one delivery, from its envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct HookToolInput {
    pub bytes: Vec<u8>,
    pub input: JsonObject,
    pub target: HookOrreryTarget,
}

/// Build the envelope for `hook` and resolve its template from it. `envelope-too-large`,
/// `context-unavailable` or `template-field-missing` when it cannot.
pub fn hook_tool_input(
    hook: &DeclaredHook,
    event: &LifecycleEvent,
    setup: &HookSetup,
    delivery: HookEnvelopeDelivery,
    run: Option<HookEnvelopeScope>,
) -> std::result::Result<HookToolInput, HookFailureReason> {
    let mcp = hook.definition.mcp.as_ref().map(|mcp| &mcp.input);
    let template = mcp.or_else(|| hook.definition.orrery.as_ref().map(|orrery| &orrery.input));
    let bytes = setup.envelope(hook, event, delivery, run)?;
    let Ok(Json::Object(envelope)) = json::parse_slice(&bytes) else {
        return Err(HookFailureReason::ContextUnavailable);
    };
    let input = resolve_hook_template(template.and_then(Option::as_ref), &envelope)
        .map_err(|_| HookFailureReason::TemplateFieldMissing)?;
    Ok(HookToolInput {
        bytes,
        input,
        target: HookOrreryTarget {
            workspace_id: setup.daemon.workspace_id.clone(),
            instance_id: setup.daemon.instance_id.clone(),
        },
    })
}

/// Whether `hook` may be called now, bound to the grant its trust check saw.
pub async fn hook_tool_launch(
    hook: &DeclaredHook,
    trust: &Rc<dyn HookTrustReader>,
    variables: &HookCommandVariables,
) -> std::result::Result<HookBoundLaunch, HookLaunchRefused> {
    if hook.definition.mcp.is_none() && hook.definition.orrery.is_none() {
        return Err(HookLaunchRefused::Skip(HookSkipReason::HandlerUnavailable));
    }
    bind_hook_trust(hook, trust, variables).await
}

/// The size of an answer's JSON, when it is within the bound.
fn measured(answer: &Json) -> Option<usize> {
    Some(json::stringify(answer).len()).filter(|bytes| *bytes <= HOOK_LIMITS.response_bytes)
}

fn over_bound() -> Ended {
    let bytes = Some(HOOK_LIMITS.response_bytes + 1);
    Err((HookHttpSent::Answered, HookToolFailure::ResponseOverBound, bytes))
}

/// Common to both runners: the deadline, the stop, and the result's shape.
struct ToolRun {
    caller: Option<AbortSignal>,
    /// Aborted at the deadline or by the caller's signal.
    stopped: AbortSignal,
    _deadline: Timeout,
}

type Ended = std::result::Result<usize, (HookHttpSent, HookToolFailure, Option<usize>)>;

fn ended(sent: HookHttpSent, failure: HookToolFailure) -> Ended {
    Err((sent, failure, None))
}

impl ToolRun {
    fn start(event: HookEventName, timeout_seconds: i64, caller: Option<AbortSignal>) -> Option<Self> {
        let seconds = u64::try_from(timeout_seconds).ok()?;
        if seconds < 1 || timeout_seconds > hook_timeout_seconds(event).max {
            return None;
        }
        let deadline = AbortController::new();
        let signal = deadline.signal();
        Some(ToolRun {
            stopped: AbortSignal::any(std::iter::once(&signal).chain(&caller)),
            caller,
            _deadline: Timeout::new(seconds * 1000, move || deadline.abort_default()),
        })
    }

    /// Why it was stopped, once it was.
    fn stop_failure(&self) -> HookToolFailure {
        if self.caller.as_ref().is_some_and(AbortSignal::aborted) {
            HookToolFailure::Cancelled
        } else {
            HookToolFailure::Timeout
        }
    }

    /// Wait for `call` until the stop; `None` when stopped first. The call begins at once, with nothing
    /// between the caller's last check and it, and one that is stopped goes on until it heeds its signal.
    async fn race<T: 'static>(&self, mut call: LocalBoxFuture<'static, Result<T>>) -> Option<Result<T>> {
        let first = tokio::select! {
            biased;
            answer = &mut call => Some(answer),
            _ = self.stopped.wait() => None,
        };
        if first.is_none() {
            spawn(async move {
                let _ = call.await;
            });
        }
        first
    }

    fn result(started: Instant, ended: Ended) -> HookToolResult {
        let (sent, failure, response_bytes) = match ended {
            Ok(bytes) => (HookHttpSent::Answered, None, Some(bytes)),
            Err((sent, failure, bytes)) => (sent, Some(failure), bytes),
        };
        HookToolResult {
            outcome: match failure {
                None => HookToolOutcome::Ok,
                Some(HookToolFailure::Timeout) => HookToolOutcome::Timeout,
                Some(_) => HookToolOutcome::Failed,
            },
            failure,
            sent,
            response_bytes,
            duration_ms: (started.elapsed().as_secs_f64() * 1000.0).round() as i64,
        }
    }
}

/// One `mcp` delivery's call, resolved by its caller.
#[derive(Debug, Clone, PartialEq)]
pub struct HookMcpRequest {
    pub hook_ref: String,
    pub event: HookEventName,
    pub delivery_id: String,
    pub server: String,
    pub tool: String,
    pub input: JsonObject,
    pub principal_id: String,
    /// The digest of the server's definition the hook's trust covers ([`HookBoundLaunch`]).
    pub server_definition: Option<String>,
    /// The run the event belongs to; absent outside a run.
    pub run_id: Option<String>,
    pub timeout_seconds: i64,
}

/// What a tool call is bound to and stopped by.
#[derive(Clone)]
pub struct HookToolCallOptions {
    pub confirm_trust: Rc<dyn Fn() -> HookHttpTrustConfirmation>,
    /// `mcp` only: awaited once the grant was given, before the call. A durable caller records its
    /// intent here; an error calls nothing.
    pub before_send: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>>,
    pub signal: Option<AbortSignal>,
}

/// Call one `mcp` hook's tool once: the grant afresh, then `before_send` (the intent), then trust and
/// the grant again synchronously, then the call. Every problem is a result.
pub async fn run_hook_mcp(
    request: HookMcpRequest,
    settings: &HookMcpSettings,
    options: HookToolCallOptions,
) -> HookToolResult {
    let started = Instant::now();
    let ended = match ToolRun::start(request.event, request.timeout_seconds, options.signal.clone()) {
        Some(run) => call_mcp(&run, request, settings, options).await,
        None => ended(HookHttpSent::No, HookToolFailure::Refused),
    };
    ToolRun::result(started, ended)
}

async fn call_mcp(
    run: &ToolRun,
    request: HookMcpRequest,
    settings: &HookMcpSettings,
    options: HookToolCallOptions,
) -> Ended {
    use HookHttpSent::{Answered, No, Unknown};
    // The grant, afresh: a principal that no longer holds the server is refused before anything.
    let grant = (settings.grant)(HookMcpUse {
        principal_id: request.principal_id.clone(),
        server: request.server.clone(),
        hook_ref: request.hook_ref.clone(),
        delivery_id: request.delivery_id.clone(),
        event: request.event,
        server_definition: request.server_definition,
        run_id: request.run_id,
    });
    let grant = match run.race(grant).await {
        None => return ended(No, run.stop_failure()),
        Some(Ok(HookToolGrant::Granted(held))) => held,
        Some(Ok(HookToolGrant::Refused)) => return ended(No, HookToolFailure::Refused),
        Some(Ok(HookToolGrant::NotGranted) | Err(_)) => return ended(No, HookToolFailure::ServerNotGranted),
    };
    if run.stopped.aborted() {
        return ended(No, run.stop_failure());
    }
    if let Some(before_send) = &options.before_send
        && before_send().await.is_err()
    {
        return ended(No, HookToolFailure::IntentUnrecorded);
    }
    if run.stopped.aborted() {
        return ended(No, run.stop_failure());
    }
    // The boundary: trust and the grant, synchronously, with nothing between them and the call. The
    // transport asks again (`confirm`) once its server is up, before the tool call leaves.
    let gone = Rc::new(Cell::new(None));
    let confirm: Rc<dyn Fn() -> bool> = {
        let (gone, still, confirm_trust) = (gone.clone(), grant.still.clone(), options.confirm_trust);
        Rc::new(move || {
            gone.set(if confirm_trust().is_err() {
                Some(HookToolFailure::Untrusted)
            } else {
                match still() {
                    HookGrantStands::Yes => None,
                    HookGrantStands::No => Some(HookToolFailure::ServerNotGranted),
                    HookGrantStands::Stale => Some(HookToolFailure::Connect),
                }
            });
            gone.get().is_none()
        })
    };
    if !confirm() {
        return ended(No, gone.get().unwrap_or(HookToolFailure::Untrusted));
    }
    let call = (settings.call)(HookMcpCall {
        server: request.server,
        tool: request.tool,
        arguments: request.input,
        principal_id: request.principal_id,
        hook_ref: request.hook_ref,
        delivery_id: request.delivery_id,
        grant,
        confirm,
        signal: run.stopped.clone(),
    });
    match run.race(call).await {
        None => ended(Unknown, run.stop_failure()),
        Some(Err(error)) if never_left(&error) => ended(No, gone.get().unwrap_or(HookToolFailure::Connect)),
        Some(Err(_)) => ended(Unknown, HookToolFailure::ConnectionLost),
        Some(Ok(answer)) if answer.over_bound => over_bound(),
        Some(Ok(answer)) => match measured(&answer.content) {
            None => over_bound(),
            Some(bytes) if answer.is_error => Err((Answered, HookToolFailure::ToolError, Some(bytes))),
            Some(bytes) => Ok(bytes),
        },
    }
}

/// One `orrery` delivery's call, resolved by its caller.
#[derive(Debug, Clone, PartialEq)]
pub struct HookOrreryRequest {
    pub hook_ref: String,
    pub event: HookEventName,
    pub delivery_id: String,
    pub tool: String,
    pub input: JsonObject,
    pub target: HookOrreryTarget,
    /// The run that triggered the hook; absent for an event outside a run, and for `run.admit`.
    pub run_id: Option<String>,
    pub principal_id: String,
    pub timeout_seconds: i64,
}

/// Call one `orrery` hook's tool once, as the trusting principal with `via: { hook, delivery }`:
/// the tool's kind, the run, trust synchronously, then the call. Every problem is a result.
pub async fn run_hook_orrery(
    request: HookOrreryRequest,
    settings: &HookOrrerySettings,
    options: HookToolCallOptions,
) -> HookToolResult {
    let started = Instant::now();
    let ended = match ToolRun::start(request.event, request.timeout_seconds, options.signal.clone()) {
        Some(run) => call_orrery(&run, request, settings, options).await,
        None => ended(HookHttpSent::No, HookToolFailure::Refused),
    };
    ToolRun::result(started, ended)
}

async fn call_orrery(
    run: &ToolRun,
    request: HookOrreryRequest,
    settings: &HookOrrerySettings,
    options: HookToolCallOptions,
) -> Ended {
    use HookHttpSent::{No, Unknown};
    let Some(kind) = hook_orrery_tool_kind(&request.tool) else {
        return ended(No, HookToolFailure::ToolNotAllowed);
    };
    let mut arguments = request.input;
    // Only the triggering run, under any route: a runId argument that names another is refused,
    // and a run tool is always given the triggering run.
    let names_another = |run_id: &Json| request.run_id.is_none() || run_id.as_str() != request.run_id.as_deref();
    if arguments.get("runId").is_some_and(names_another) {
        return ended(No, HookToolFailure::RunNotAllowed);
    }
    if kind == HookOrreryToolKind::Run {
        let Some(run_id) = &request.run_id else {
            return ended(No, HookToolFailure::RunNotAllowed);
        };
        arguments.insert("runId".to_owned(), json!(run_id));
    }
    let confirm: Rc<dyn Fn() -> bool> = {
        let confirm_trust = options.confirm_trust;
        Rc::new(move || confirm_trust().is_ok())
    };
    if !confirm() {
        return ended(No, HookToolFailure::Untrusted);
    }
    let call = (settings.execute)(HookOrreryCall {
        principal_id: request.principal_id,
        tool: request.tool,
        kind,
        arguments,
        target: request.target,
        run_id: request.run_id,
        via: HookVia {
            hook: request.hook_ref,
            delivery: request.delivery_id,
        },
        confirm,
        signal: run.stopped.clone(),
    });
    match run.race(call).await {
        None => ended(Unknown, run.stop_failure()),
        Some(Err(error)) if never_left(&error) => ended(No, HookToolFailure::Untrusted),
        Some(Err(_)) => ended(Unknown, HookToolFailure::ConnectionLost),
        Some(Ok(HookOrreryAnswer::Refused { code, sent })) => ended(sent, code),
        Some(Ok(HookOrreryAnswer::Answered { result })) => measured(&result).map_or_else(over_bound, Ok),
    }
}

/// Whether another attempt may get past `failure`. The others no later attempt changes: the
/// definition, the grant or the configuration must change first.
pub fn hook_tool_retryable(failure: HookFailureReason) -> bool {
    !matches!(
        failure,
        HookFailureReason::Refused
            | HookFailureReason::TemplateFieldMissing
            | HookFailureReason::ServerNotGranted
            | HookFailureReason::ToolNotAllowed
            | HookFailureReason::RunNotAllowed
            | HookFailureReason::Untrusted
            | HookFailureReason::Forbidden
            | HookFailureReason::ToolError
            | HookFailureReason::ResponseOverBound
    )
}

enum GateCall<'a> {
    Mcp(&'a orrery_model::HookMcpHandler, &'a HookMcpSettings),
    Orrery(&'a orrery_model::HookOrreryHandler, &'a HookOrrerySettings),
}

/// Ask one `mcp` or `orrery` hook at a gate: called once, never with an outbox (a gate is
/// synchronous). A call that succeeded is `continue`; its answer is never read as a decision.
/// Anything else is a failure, by fixed code. Fails only when `ask.signal` was aborted.
pub async fn ask_hook_tool(
    hook: &DeclaredHook,
    event: &LifecycleEvent,
    ask: &HookGateAsk<'_>,
) -> Result<HookGateAnswer> {
    let call = match (&hook.definition.mcp, &hook.definition.orrery) {
        (Some(mcp), orrery) if orrery.is_none() || ask.setup.orrery.is_some() => {
            ask.setup.mcp.as_ref().map(|settings| GateCall::Mcp(mcp, settings))
        }
        (None, Some(orrery)) => ask
            .setup
            .orrery
            .as_ref()
            .map(|settings| GateCall::Orrery(orrery, settings)),
        _ => None,
    };
    let Some(call) = call else {
        return Ok(Err(HookSkipReason::HandlerUnavailable.as_str()));
    };
    let launch = match hook_tool_launch(hook, &ask.setup.trust, ask.variables).await {
        Ok(launch) => launch,
        Err(refused) => return Ok(Err(refused.as_str())),
    };
    let built = match hook_tool_input(hook, event, ask.setup, ask.delivery(), ask.run.cloned()) {
        Ok(built) => built,
        Err(reason) => return Ok(Err(reason.as_str())),
    };
    let options = HookToolCallOptions {
        confirm_trust: launch.confirm_trust,
        before_send: None,
        signal: Some(ask.signal.clone()),
    };
    let run_id = event.run_id.clone();
    let result = match call {
        GateCall::Mcp(mcp, settings) => {
            let request = HookMcpRequest {
                hook_ref: hook.r#ref.clone(),
                event: event.name,
                delivery_id: ask.delivery_id.clone(),
                server: mcp.server.clone(),
                tool: mcp.tool.clone(),
                input: built.input,
                principal_id: launch.principal_id,
                server_definition: launch.server_definition,
                run_id,
                timeout_seconds: ask.seconds,
            };
            run_hook_mcp(request, settings, options).await
        }
        GateCall::Orrery(orrery, settings) => {
            let request = HookOrreryRequest {
                hook_ref: hook.r#ref.clone(),
                event: event.name,
                delivery_id: ask.delivery_id.clone(),
                tool: orrery.tool.clone(),
                input: built.input,
                target: built.target,
                // `run.admit`'s run does not exist yet: nothing may act on it.
                run_id: run_id.filter(|_| event.name != HookEventName::RunAdmit),
                principal_id: launch.principal_id,
                timeout_seconds: ask.seconds,
            };
            run_hook_orrery(request, settings, options).await
        }
    };
    ask.signal.check()?;
    if result.outcome != HookToolOutcome::Ok {
        let failure = result.failure.map(HookToolFailure::as_str);
        return Ok(Err(failure.unwrap_or(HookFailureReason::HandlerError.as_str())));
    }
    Ok(Ok(HookDecisionObject {
        decision: Some(HookDecisionValue::Continue),
        ..HookDecisionObject::default()
    }))
}

// ------------------------------------------------------------ observe deliveries

/// One `mcp` attempt as the outbox records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookMcpAttempt {
    pub attempt: HookEffectAttempt,
    pub hook_ref: String,
    pub event: HookEventName,
    pub server: String,
    pub tool: String,
}

/// The effect outbox of `mcp` observe deliveries: one effect per attempt, its intent durable before
/// the call, exactly one outcome after (`EffectOutbox`, #1852). Ids, digests, sizes and fixed codes.
#[derive(Clone)]
pub struct HookMcpEffects {
    outbox: HookMcpEffectOutbox,
    writes: EffectWrites,
}

impl HookMcpEffects {
    pub fn new(
        outbox: HookMcpEffectOutbox,
        now: Rc<dyn Fn() -> String>,
        write_options: Option<HookEffectWriteOptions>,
    ) -> Self {
        HookMcpEffects {
            outbox,
            writes: EffectWrites {
                now,
                options: write_options,
            },
        }
    }

    /// Make the attempt's intent durable.
    pub async fn intent(&self, attempt: &HookMcpAttempt, input: &JsonObject) -> Result<()> {
        let of = &attempt.attempt;
        let canonical = canonical_hook_json(&Json::Object(input.clone()));
        let sent = string::to_utf8(&canonical);
        let intent = HookMcpEffectIntent {
            effect_id: of.effect_id(),
            delivery_id: of.delivery_id.clone(),
            attempt: of.attempt,
            hook_ref: attempt.hook_ref.clone(),
            event: attempt.event,
            server: attempt.server.clone(),
            tool: attempt.tool.clone(),
            input_digest: format!("sha256:{}", sha256_hex(sent.as_bytes())),
            input_bytes: size(sent.len()),
            created_at: (self.writes.now)(),
        };
        let outbox = hook_outbox_id(&of.journal_id);
        self.outbox.record_intent(outbox, intent, self.writes.options()).await?;
        Ok(())
    }

    /// Record the attempt's one outcome, from what the runner says the server may have seen.
    pub async fn outcome(&self, attempt: &HookEffectAttempt, result: &HookToolResult) -> Result<HookMcpEffectOutcome> {
        let outcome = if result.outcome == HookToolOutcome::Ok {
            HookMcpEffectOutcomeOutcome::Success
        } else if result.sent == HookHttpSent::Unknown {
            HookMcpEffectOutcomeOutcome::Uncertain
        } else {
            HookMcpEffectOutcomeOutcome::Failed
        };
        let failure = result.failure.unwrap_or(HookToolFailure::ConnectionLost).as_str();
        let reason = HookMcpEffectOutcomeReason::parse(failure).unwrap_or(HookMcpEffectOutcomeReason::ConnectionLost);
        let outcome = HookMcpEffectOutcome {
            effect_id: attempt.effect_id(),
            outcome,
            reason: (outcome != HookMcpEffectOutcomeOutcome::Success).then_some(reason),
            response_bytes: result.response_bytes.map(size),
            at: (self.writes.now)(),
        };
        self.record(attempt, outcome).await
    }

    pub async fn view(&self, attempt: &HookEffectAttempt) -> Result<Option<HookMcpEffectView>> {
        let outbox = hook_outbox_id(&attempt.journal_id);
        self.outbox.get(outbox, &attempt.effect_id()).await
    }

    /// After a crash: an intent with no outcome is recorded `uncertain` (`interrupted`), once.
    pub async fn interrupted(&self, attempt: &HookEffectAttempt) -> Result<()> {
        let outcome = HookMcpEffectOutcome {
            effect_id: attempt.effect_id(),
            outcome: HookMcpEffectOutcomeOutcome::Uncertain,
            reason: Some(HookMcpEffectOutcomeReason::Interrupted),
            response_bytes: None,
            at: (self.writes.now)(),
        };
        self.record(attempt, outcome).await?;
        Ok(())
    }

    async fn record(&self, attempt: &HookEffectAttempt, outcome: HookMcpEffectOutcome) -> Result<HookMcpEffectOutcome> {
        let outbox = hook_outbox_id(&attempt.journal_id);
        let recorded = self
            .outbox
            .record_outcome(outbox, outcome, self.writes.options())
            .await?;
        Ok(recorded.outcome)
    }
}
