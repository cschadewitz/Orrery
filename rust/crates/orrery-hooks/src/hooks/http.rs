//! Hooks (#1942, experimental flag `hooks`; docs/hooks.md "The `http` handler's contract"): what the
//! dispatcher and the gates share for `http` hooks.
//!
//! - **Trust** (`hook_http_launch`): `HookTrustStore::check` afresh at every send; only `trusted`
//!   goes on. The send is then bound to that trust at its outbound boundary: the launch's
//!   `confirm_trust`, which the runner calls synchronously as the last thing before the connection is
//!   opened, reads the hook's record again (`HookTrustStore::current_sync`) and refuses unless it is
//!   the very record the check saw. A revocation, a re-trust (to any digest) or a record gone in
//!   between sends nothing and fails `untrusted`, final. An `http` hook's trust hash covers its
//!   whole definition as written: the URL, each header's literal value or secret id (never a
//!   secret's value) and the signing key's secret id, so a change to any of them ends trust. There
//!   is no program to pin and no writable-root check.
//! - **Gates** (`ask_hook_http`): the envelope is built by `build_hook_envelope` only, posted once
//!   (`run_hook_http`) under a fresh delivery id, and the answer taken only when a whole answer came
//!   back and the event takes it. Anything else is a failure, by fixed code, which the gate counts
//!   as its event's failure decision. Every answer then goes through `run_gates`, so it only makes the
//!   decision stricter. Gates are synchronous: no outbox.
//! - **Observe deliveries** go through the effect outbox (`HookHttpEffects`): the attempt's intent is
//!   durable before the request is made (the runner's `before_send`), and exactly one outcome after.

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, ErrorCode, LocalBoxFuture, OrreryError, Result, finish};
use orrery_core::hooks::{DeclaredHook, HookCommandVariables, HookDecisionObject, HookEventName};
use orrery_model::{
    EnvValue, HookHttpEffectIntent, HookHttpEffectOutcome, HookHttpEffectOutcomeOutcome, HookHttpEffectOutcomeReason,
    HookHttpHandlerHeaders,
};
use orrery_store::{
    HookFailureReason, HookHttpEffectOutbox, HookHttpEffectView, HookSkipReason, HookTrustCheck, HookTrustRecord,
    HookTrustStore, InboxWriteOptions, hook_outbox_id,
};
use orrery_sys::crypto::sha256_hex;
use rustls::pki_types::CertificateDer;

use super::envelope::{HookEnvelopeDelivery, HookEnvelopeScope};
use super::launch::{HookLaunchRefused, untrusted};
use super::setup::HookSetup;
use crate::hook_runner::{
    HookCommandOutcome, HookHttpOptions, HookHttpRequest, HookHttpResult, HookHttpSent, HookHttpTrustConfirmation,
    run_hook_http,
};
use crate::lifecycle::LifecycleEvent;

/// The runner the dispatcher and gates post `http` hooks with: `run_hook_http`, or a test's.
pub type HookHttpRunner =
    Rc<dyn Fn(HookHttpRequest, HookHttpOptions) -> LocalBoxFuture<'static, Result<HookHttpResult>>>;

/// What the daemon gives every `http` hook it posts.
#[derive(Clone, Default)]
pub struct HookHttpSettings {
    pub runner: Option<HookHttpRunner>,
    /// Trust anchors in place of the system's (`HookHttpOptions::tls_ca`).
    pub tls_ca: Option<Vec<CertificateDer<'static>>>,
}

impl HookHttpSettings {
    /// Post `request`. It goes on to its end if the caller stops waiting.
    pub(super) async fn post(
        settings: Option<&Self>,
        request: HookHttpRequest,
        options: HookHttpOptions,
    ) -> Result<HookHttpResult> {
        let options = HookHttpOptions {
            tls_ca: settings.and_then(|settings| settings.tls_ca.clone()),
            ..options
        };
        match settings.and_then(|settings| settings.runner.as_ref()) {
            Some(runner) => finish(runner(request, options)).await,
            None => run_hook_http(request, options).await,
        }
    }
}

/// What the hook paths read trust through: `HookTrustStore`, or a test's. Command hooks read only
/// `check`.
#[async_trait(?Send)]
pub trait HookTrustReader {
    async fn check(&self, hook: &DeclaredHook, variables: &HookCommandVariables) -> Result<HookTrustCheck>;

    /// The synchronous read an `http` send is bound to at its outbound boundary (#1942). Without it no
    /// hook without a program is sent (`trust-check-failed`).
    fn current_sync(&self, _reference: &str) -> Result<Option<HookTrustRecord>> {
        Err(OrreryError::plain("this trust reader has no synchronous read"))
    }
}

#[async_trait(?Send)]
impl HookTrustReader for HookTrustStore {
    async fn check(&self, hook: &DeclaredHook, variables: &HookCommandVariables) -> Result<HookTrustCheck> {
        HookTrustStore::check(self, hook, variables).await
    }

    fn current_sync(&self, reference: &str) -> Result<Option<HookTrustRecord>> {
        HookTrustStore::current_sync(self, reference)
    }
}

/// The same grant: one trust of one definition. A revocation and re-trust is another grant.
fn same_grant(a: &HookTrustRecord, b: &HookTrustRecord) -> bool {
    a.r#ref == b.r#ref && a.trust_hash == b.trust_hash && a.trusted_at == b.trusted_at && a.by == b.by
}

/// A launch bound to one grant.
#[derive(Clone)]
pub struct HookBoundLaunch {
    /// The runner's `confirm_trust`: synchronous, a yes only while the hook's trust record is still the
    /// one this launch's check saw (same trust hash, same grant).
    pub confirm_trust: Rc<dyn Fn() -> HookHttpTrustConfirmation>,
    /// The principal recorded as granting the trust (`HookTrustRecord::by`).
    pub principal_id: String,
    /// The digest of the `mcp` hook's server that the trust covers.
    pub server_definition: Option<String>,
}

/// Whether `hook`'s `http` handler may be posted to now: trusted, afresh. When it may, the grant
/// the check saw is read back at once (synchronously) and held; `confirm_trust` compares the record
/// as it is at the send with it.
pub async fn hook_http_launch(
    hook: &DeclaredHook,
    trust: &Rc<dyn HookTrustReader>,
    variables: &HookCommandVariables,
) -> std::result::Result<HookBoundLaunch, HookLaunchRefused> {
    if hook.definition.http.is_none() {
        return Err(HookLaunchRefused::Skip(HookSkipReason::HandlerUnavailable));
    }
    bind_hook_trust(hook, trust, variables).await
}

/// Trust, afresh, for a hook with no program (`http`, `mcp`, `orrery`), bound to the grant the check
/// saw: `confirm_trust` reads the hook's record again synchronously (`HookTrustStore::current_sync`)
/// and is a yes only while it is that very grant. Without a synchronous read nothing is bound, so
/// nothing is sent (`trust-check-failed`).
pub async fn bind_hook_trust(
    hook: &DeclaredHook,
    trust: &Rc<dyn HookTrustReader>,
    variables: &HookCommandVariables,
) -> std::result::Result<HookBoundLaunch, HookLaunchRefused> {
    let skip = |reason| Err(HookLaunchRefused::Skip(reason));
    let trusted = match trust.check(hook, variables).await {
        Ok(HookTrustCheck::Trusted(trusted)) => trusted,
        Ok(HookTrustCheck::Untrusted { reason, .. }) => return Err(untrusted(reason)),
        Err(_) => return Err(HookLaunchRefused::TrustCheckFailed),
    };
    let Ok(granted) = trust.current_sync(&hook.r#ref) else {
        return Err(HookLaunchRefused::TrustCheckFailed);
    };
    // A hook with no program: a check that names one is not this hook's.
    if trusted.program.is_some() {
        return skip(HookSkipReason::DefinitionChanged);
    }
    // Trust changed while it was being checked: revoked, or re-trusted to another definition.
    let Some(held) = granted else {
        return skip(HookSkipReason::Untrusted);
    };
    if held.trust_hash != trusted.trust_hash {
        return skip(HookSkipReason::DefinitionChanged);
    }
    let principal_id = held.by.clone();
    let (trust, reference) = (trust.clone(), hook.r#ref.clone());
    Ok(HookBoundLaunch {
        principal_id,
        server_definition: trusted.server_definition,
        confirm_trust: Rc::new(move || {
            let refused = |reason: &str| Err(reason.to_owned());
            match trust.current_sync(&reference) {
                Err(_) => refused(HookFailureReason::TrustCheckFailed.as_str()),
                Ok(None) => refused(HookSkipReason::Untrusted.as_str()),
                Ok(Some(now)) if same_grant(&now, &held) => Ok(()),
                Ok(Some(_)) => refused(HookSkipReason::DefinitionChanged.as_str()),
            }
        }),
    })
}

/// What a request for an `http` hook needs that its definition does not say.
pub struct HookHttpInput<'a> {
    pub event: HookEventName,
    pub delivery_id: String,
    pub envelope: Vec<u8>,
    pub timeout_seconds: i64,
    pub allowed_urls: Option<&'a [String]>,
}

/// The request for `hook`'s `http` handler.
pub fn hook_http_request(hook: &DeclaredHook, input: HookHttpInput<'_>) -> Result<HookHttpRequest> {
    let Some(http) = &hook.definition.http else {
        return Err(OrreryError::new(ErrorCode::Internal, "not an http hook"));
    };
    let headers = http.headers.iter().flatten().map(|(name, value)| {
        let value = match value {
            HookHttpHandlerHeaders::String(text) => EnvValue::String(text.clone()),
            HookHttpHandlerHeaders::SecretRef(secret) => EnvValue::SecretRef(secret.clone()),
        };
        (name.clone(), value)
    });
    Ok(HookHttpRequest {
        hook_id: hook.definition.id.clone(),
        event: input.event,
        delivery_id: input.delivery_id,
        on_failure: hook.definition.on_failure,
        url: http.url.clone(),
        headers: headers.collect(),
        signing_key: http.signing_key.clone(),
        allowed_urls: Some(input.allowed_urls.unwrap_or_default().to_vec()),
        envelope: input.envelope,
        timeout_seconds: input.timeout_seconds,
    })
}

/// A gate hook's answer, or why it gave none that can be taken, by fixed code.
pub type HookGateAnswer = std::result::Result<HookDecisionObject, &'static str>;

/// One hook asked at a gate: what it needs that the setup and its definition do not say.
pub struct HookGateAsk<'a> {
    pub setup: &'a HookSetup,
    pub variables: &'a HookCommandVariables,
    /// `hooks.http.allowedUrls` as the hook's configuration has them; nothing is allowed when absent.
    pub allowed_urls: Option<&'a [String]>,
    pub run: Option<&'a HookEnvelopeScope>,
    pub delivery_id: String,
    pub seconds: i64,
    /// How long past the hook's own timeout the runner may take to come back, in ms.
    pub grace_ms: u64,
    pub signal: &'a AbortSignal,
}

impl HookGateAsk<'_> {
    pub(super) fn delivery(&self) -> HookEnvelopeDelivery {
        HookEnvelopeDelivery {
            id: self.delivery_id.clone(),
            redelivery: false,
        }
    }

    /// Wait for a runner, which is given the signal to stop on. The runner keeps its own timeout; this
    /// deadline only bounds a runner that never returns. Fails only when the gate's signal was aborted.
    pub(super) async fn within_deadline<T>(
        &self,
        run: impl AsyncFnOnce(AbortSignal) -> Result<T>,
    ) -> Result<std::result::Result<T, &'static str>> {
        let stop = AbortController::new();
        let _abandon = self.signal.on_abort({
            let stop = stop.clone();
            move |reason| stop.abort(reason.clone())
        });
        let seconds = u64::try_from(self.seconds).unwrap_or_default();
        let deadline = Duration::from_millis(seconds * 1000 + self.grace_ms);
        let ran = tokio::select! {
            biased;
            ran = run(stop.signal()) => Some(ran),
            () = tokio::time::sleep(deadline) => None,
        };
        let answered = match ran {
            Some(Ok(result)) => Ok(result),
            Some(Err(_)) => Err(HookFailureReason::HandlerError.as_str()),
            None => {
                stop.abort(OrreryError::new(ErrorCode::Cancelled, "the hook's deadline passed"));
                Err(HookFailureReason::Timeout.as_str())
            }
        };
        self.signal.check()?;
        Ok(answered)
    }
}

/// Ask one `http` hook at a gate. Fails only when `ask.signal` was aborted.
pub async fn ask_hook_http(
    hook: &DeclaredHook,
    event: &LifecycleEvent,
    ask: &HookGateAsk<'_>,
) -> Result<HookGateAnswer> {
    let launch = match hook_http_launch(hook, &ask.setup.trust, ask.variables).await {
        Ok(launch) => launch,
        Err(refused) => return Ok(Err(refused.as_str())),
    };
    let envelope = match ask.setup.envelope(hook, event, ask.delivery(), ask.run.cloned()) {
        Ok(envelope) => envelope,
        Err(reason) => return Ok(Err(reason.as_str())),
    };
    let input = HookHttpInput {
        event: event.name,
        delivery_id: ask.delivery_id.clone(),
        envelope,
        timeout_seconds: ask.seconds,
        allowed_urls: ask.allowed_urls,
    };
    let request = hook_http_request(hook, input)?;
    let result = ask.within_deadline(async |signal| {
        let options = HookHttpOptions {
            secrets: ask.setup.secrets.clone(),
            signal: Some(signal),
            confirm_trust: Some(launch.confirm_trust.clone()),
            ..HookHttpOptions::default()
        };
        HookHttpSettings::post(ask.setup.http.as_ref(), request, options).await
    });
    Ok(result.await?.and_then(judge_hook_http_gate_result))
}

/// Whether the receiver gave a whole answer that the event takes.
fn answered(result: &HookHttpResult) -> bool {
    result.sent == HookHttpSent::Answered
        && matches!(result.outcome, HookCommandOutcome::Ok | HookCommandOutcome::Blocked)
}

/// The one place a gate takes an `http` hook's answer: a whole answer its event takes, only.
pub fn judge_hook_http_gate_result(result: HookHttpResult) -> HookGateAnswer {
    if !answered(&result) {
        return Err(match (result.failure, result.outcome) {
            (Some(failure), _) => failure.as_str(),
            (None, HookCommandOutcome::Timeout) => HookFailureReason::Timeout.as_str(),
            (None, _) => HookFailureReason::HandlerError.as_str(),
        });
    }
    Ok(HookDecisionObject {
        decision: Some(result.decision),
        reason: result.reason,
        context: result.context,
        note: result.note,
    })
}

// ------------------------------------------------------------ observe deliveries

/// Whether another attempt may get past `failure`. The others no later attempt changes: the
/// definition or the configuration must change first.
pub fn hook_http_retryable(failure: HookFailureReason) -> bool {
    !matches!(
        failure,
        HookFailureReason::Refused
            | HookFailureReason::Untrusted
            | HookFailureReason::UrlNotAllowed
            | HookFailureReason::Secret
            | HookFailureReason::Redirect
            | HookFailureReason::DecisionInvalid
    )
}

/// One attempt of a delivery, as an effect outbox names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEffectAttempt {
    pub journal_id: String,
    pub delivery_id: String,
    pub attempt: i64,
}

impl HookEffectAttempt {
    /// An attempt's effect id: its delivery's id and the attempt number.
    pub(super) fn effect_id(&self) -> String {
        format!("{}.{}", self.delivery_id, self.attempt)
    }
}

/// One attempt of an `http` delivery as the outbox records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookHttpAttempt {
    pub attempt: HookEffectAttempt,
    pub hook_ref: String,
    pub event: HookEventName,
}

/// What every write to an effect outbox needs: the time, and the caller's fence.
#[derive(Clone)]
pub(super) struct EffectWrites {
    pub now: Rc<dyn Fn() -> String>,
    pub options: Option<HookEffectWriteOptions>,
}

/// How each write to an effect outbox is guarded; asked at every write.
pub type HookEffectWriteOptions = Rc<dyn Fn() -> InboxWriteOptions>;

impl EffectWrites {
    pub(super) fn options(&self) -> InboxWriteOptions {
        self.options.as_ref().map(|options| options()).unwrap_or_default()
    }
}

/// The effect outbox of `http` observe deliveries: one effect per attempt, its intent durable before
/// the request, exactly one outcome after (`EffectOutbox`, #1852). Ids, digests, sizes and fixed
/// codes only.
#[derive(Clone)]
pub struct HookHttpEffects {
    outbox: HookHttpEffectOutbox,
    writes: EffectWrites,
}

impl HookHttpEffects {
    pub fn new(
        outbox: HookHttpEffectOutbox,
        now: Rc<dyn Fn() -> String>,
        write_options: Option<HookEffectWriteOptions>,
    ) -> Self {
        HookHttpEffects {
            outbox,
            writes: EffectWrites {
                now,
                options: write_options,
            },
        }
    }

    /// Make the attempt's intent durable. A replay of the same intent is fine; another is refused.
    pub async fn intent(&self, attempt: &HookHttpAttempt, body: &[u8]) -> Result<()> {
        let of = &attempt.attempt;
        let intent = HookHttpEffectIntent {
            effect_id: of.effect_id(),
            delivery_id: of.delivery_id.clone(),
            attempt: of.attempt,
            hook_ref: attempt.hook_ref.clone(),
            event: attempt.event,
            body_digest: format!("sha256:{}", sha256_hex(body)),
            body_bytes: size(body.len()),
            created_at: (self.writes.now)(),
        };
        let outbox = hook_outbox_id(&of.journal_id);
        self.outbox.record_intent(outbox, intent, self.writes.options()).await?;
        Ok(())
    }

    /// Record the attempt's one outcome, from what the runner says the receiver may have seen.
    pub async fn outcome(&self, attempt: &HookEffectAttempt, result: &HookHttpResult) -> Result<HookHttpEffectOutcome> {
        let outcome = if answered(result) {
            HookHttpEffectOutcomeOutcome::Success
        } else if result.sent == HookHttpSent::Unknown {
            HookHttpEffectOutcomeOutcome::Uncertain
        } else {
            HookHttpEffectOutcomeOutcome::Failed
        };
        let failure = result.failure.map_or("connection-lost", |failure| failure.as_str());
        let reason = HookHttpEffectOutcomeReason::parse(failure).unwrap_or(HookHttpEffectOutcomeReason::ConnectionLost);
        let outcome = HookHttpEffectOutcome {
            effect_id: attempt.effect_id(),
            outcome,
            reason: (outcome != HookHttpEffectOutcomeOutcome::Success).then_some(reason),
            http_status: result.http_status.map(i64::from),
            response_bytes: result.response_bytes.map(size),
            at: (self.writes.now)(),
        };
        self.record(attempt, outcome).await
    }

    /// The attempt's effect, if its intent was recorded.
    pub async fn view(&self, attempt: &HookEffectAttempt) -> Result<Option<HookHttpEffectView>> {
        let outbox = hook_outbox_id(&attempt.journal_id);
        self.outbox.get(outbox, &attempt.effect_id()).await
    }

    /// After a crash: an attempt whose intent has no outcome is recorded `uncertain` (`interrupted`),
    /// once. Its next attempt, under the same delivery id, is its only reconciliation.
    pub async fn interrupted(&self, attempt: &HookEffectAttempt) -> Result<()> {
        let outcome = HookHttpEffectOutcome {
            effect_id: attempt.effect_id(),
            outcome: HookHttpEffectOutcomeOutcome::Uncertain,
            reason: Some(HookHttpEffectOutcomeReason::Interrupted),
            http_status: None,
            response_bytes: None,
            at: (self.writes.now)(),
        };
        self.record(attempt, outcome).await?;
        Ok(())
    }

    async fn record(
        &self,
        attempt: &HookEffectAttempt,
        outcome: HookHttpEffectOutcome,
    ) -> Result<HookHttpEffectOutcome> {
        let outbox = hook_outbox_id(&attempt.journal_id);
        let recorded = self
            .outbox
            .record_outcome(outbox, outcome, self.writes.options())
            .await?;
        Ok(recorded.outcome)
    }
}

/// A length as a record keeps it.
pub(super) fn size(bytes: usize) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}
