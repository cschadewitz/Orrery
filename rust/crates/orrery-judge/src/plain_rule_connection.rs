//! Assembling a plain-language rule judge from configuration (#701): the configured provider, the
//! HTTPS sender for its pinned destination, and the person's own key through the #336 secret lease,
//! composed into one [`JudgePermission`]. Inactive: nothing here reads Orrery's config, registers the
//! judge or calls it. The evaluation slot and its activation are separate, reviewed steps.
//!
//! ```yaml
//! review.plainRules.judge:
//!   provider: { kind: anthropic }                 # or { kind: openai-compatible, model: ... }
//!   destination: https://api.anthropic.com/v1/messages
//!   credential: judge-key                         # a `secrets:` entry pinned to that destination
//!   limits: { timeoutMs: 5000, maxCallsPerDay: 200 }
//! ```
//!
//! Preparation is fail-closed and contacts only two metadata lookups: the credential binding
//! (`describe`) and the disclosure grant (`find`). No key is read and nothing is sent until the judge
//! is called. At every call:
//! - the daily budget is reserved first and never refunded (over it the call fails, which the judge
//!   reports as `Unavailable`, so the person is asked). It comes from the injected [`JudgeBudget`]:
//!   `daemon_judge_budget` is shared by every judge using the same key and destination and survives
//!   restarts. `durable_budget` is true only for a budget qualified by a reviewed daemon integration
//!   (none yet), and activation requires it;
//! - the key is leased for that one request only, for purpose `review-judge` and the pinned
//!   destination;
//! - the disclosure grant is rechecked as the lease's last awaited step, and again synchronously at
//!   the dispatch itself (`current_now`), with the call's cancellation, in the turn that calls the
//!   sender. The send happens only after both pass; a revoked, expired or changed grant, or a
//!   cancelled call, stops it.
//!
//! A judge whose provider names one of the person's own agents instead has no destination or key:
//! [`crate::plain_rule_agent`].
//!
//! The provider is resolved once. The disclosure query names its version, and the sender's key
//! placement and headers and every request body come from that same value. Every refusal is a fixed
//! code, never a value or provider text.
//!
//! From packages/agents/src/review-judge/plain-rule-connection.ts.

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, OrreryError, Result, json};
use orrery_contracts::agents::JudgePermission;
use orrery_fetch::Fetch;
use orrery_js::json::stringify;
use orrery_js::{number, regexp};
use orrery_model::AgentSpec;
use serde_json::Value;

use crate::connection::{JUDGE_DISCLOSURE_PURPOSE, JudgeCredentialService, JudgeCredentialUse, JudgeDelivery};
use crate::https_sender::{HttpsJudgeSender, HttpsJudgeSenderInvalid, HttpsJudgeSenderOptions};
use crate::judge_budget::{JudgeBudget, JudgeClock, judge_budget_key, system_clock};
use crate::plain_rule::{
    DEFAULT_PLAIN_RULE_LIMITS, PlainRuleActionClass, PlainRuleJudgeLimits, PlainRuleJudgeOptions, PlainRuleTransport,
    create_plain_rule_judge, plain_rule_judge_config_ref,
};
use crate::plain_rule_agent::{
    PlainRuleAgents, ResolvedPlainRuleAgent, is_plain_rule_agent_config, plain_rule_agent_disclosure_query,
    prepare_plain_rule_agent_judge,
};
use crate::plain_rule_grant::{ApprovedGrant, approved_grant, grant_unchanged};
use crate::plain_rule_providers::{
    ResolvedPlainRuleProvider, create_plain_rule_provider_transport, only, positive_or, resolve_plain_rule_provider,
    sha256_text,
};
use crate::secret_credentials::judge_secret_ref;

pub const PLAIN_RULE_CONNECTION_SCHEMA: &str = "orrery-701-plain-rule-connection/v1";

/// What a disclosure grant for plain-rule judging is asked for: this destination, this provider and
/// wire format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleDisclosureQuery {
    /// [`JUDGE_DISCLOSURE_PURPOSE`].
    pub purpose: String,
    pub destination: String,
    pub provider_version: String,
    /// The class's wire format (`PlainRuleActionClass::request_schema`): each class is its own grant
    /// (#701 per-kind switches).
    pub request_schema: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleDisclosureGrant {
    pub query: PlainRuleDisclosureQuery,
    pub grant_ref: String,
    pub revision: String,
    pub expires_at: String,
}

/// A grant's current state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleGrantState {
    pub revision: String,
    pub expires_at: String,
}

/// The disclosure query a judge prepared from `config` will ask for, or `None` when the config is
/// incomplete, its provider invalid, or its destination not one the HTTPS sender accepts. An owner
/// grants exactly this: the destination, the provider version (kind, model, the provider's request
/// settings, prompt, output schema and API version) and the wire format. Preparation asks for the same
/// query from the same normalized provider.
///
/// The judge's own `limits` (per-call timeout and calls per day) are not part of it: they change
/// neither what is sent nor where, so changing them needs no new grant. Every other change to the
/// judge config does.
///
/// `agents` are the configuration's, which a judge on an agent's own sign-in
/// ([`crate::plain_rule_agent`]) names one of.
pub fn plain_rule_disclosure_query(
    config: Option<&Value>,
    action_class: PlainRuleActionClass,
    agents: &[AgentSpec],
) -> Option<PlainRuleDisclosureQuery> {
    if is_plain_rule_agent_config(config) {
        return plain_rule_agent_disclosure_query(config, action_class, agents);
    }
    let selected = select_config(config)?;
    let provider = resolve_plain_rule_provider(selected.provider)?;
    // The destination must pass the sender's endpoint rules before it can be granted, shown or
    // audited. Nothing is sent: building the sender only validates.
    let sender = sender_for(&provider, selected.destination, None).ok()?;
    (sender.destination() == selected.destination)
        .then(|| query_for(selected.destination, provider.version(action_class), action_class))
}

pub(crate) fn query_for(
    destination: &str,
    provider_version: String,
    action_class: PlainRuleActionClass,
) -> PlainRuleDisclosureQuery {
    PlainRuleDisclosureQuery {
        purpose: JUDGE_DISCLOSURE_PURPOSE.to_owned(),
        destination: destination.to_owned(),
        provider_version,
        request_schema: action_class.request_schema().to_owned(),
    }
}

fn sender_for(
    provider: &ResolvedPlainRuleProvider,
    destination: &str,
    fetch: Option<Rc<dyn Fetch>>,
) -> std::result::Result<HttpsJudgeSender, HttpsJudgeSenderInvalid> {
    let (auth, headers) = provider.sender_options();
    HttpsJudgeSender::new(HttpsJudgeSenderOptions {
        destination: destination.to_owned(),
        auth,
        headers,
        fetch,
    })
}

/// Lookup only: it can neither create nor widen a grant.
#[async_trait(?Send)]
pub trait PlainRuleDisclosureService {
    /// `None` means no approved grant.
    async fn find(
        &self,
        query: &PlainRuleDisclosureQuery,
        signal: &AbortSignal,
    ) -> Result<Option<PlainRuleDisclosureGrant>>;

    /// The grant's current state, rechecked before every send; `None` once it is revoked or unknown.
    async fn current(&self, grant_ref: &str, signal: &AbortSignal) -> Result<Option<PlainRuleGrantState>>;

    /// The same answer, synchronously, from the grant store as it is at that moment. Asked at the
    /// dispatch itself, after every awaited step, in the turn that calls the sender: a grant revoked
    /// while anything was awaited stops it.
    fn current_now(&self, grant_ref: &str) -> Result<Option<PlainRuleGrantState>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainRuleConnectionRefusal {
    Cancelled,
    IncompleteConfig,
    ProviderInvalid,
    DestinationInvalid,
    CredentialBindingMissing,
    CredentialDestinationMismatch,
    CredentialUnavailable,
    DisclosureUnavailable,
    DisclosureGrantMissing,
    DisclosureGrantMismatch,
    DisclosureGrantExpired,
    /// The configuration has no such agent, it uses another driver, or it cannot be asked (another
    /// machine).
    AgentUnusable,
    /// The route's experimental feature is off.
    AgentRouteOff,
}

impl PlainRuleConnectionRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::IncompleteConfig => "incomplete-config",
            Self::ProviderInvalid => "provider-invalid",
            Self::DestinationInvalid => "destination-invalid",
            Self::CredentialBindingMissing => "credential-binding-missing",
            Self::CredentialDestinationMismatch => "credential-destination-mismatch",
            Self::CredentialUnavailable => "credential-unavailable",
            Self::DisclosureUnavailable => "disclosure-unavailable",
            Self::DisclosureGrantMissing => "disclosure-grant-missing",
            Self::DisclosureGrantMismatch => "disclosure-grant-mismatch",
            Self::DisclosureGrantExpired => "disclosure-grant-expired",
            Self::AgentUnusable => "agent-unusable",
            Self::AgentRouteOff => "agent-route-off",
        }
    }
}

/// Which model a prepared judge asks.
#[derive(Clone, Debug, PartialEq)]
pub enum PreparedPlainRuleProvider {
    Hosted(ResolvedPlainRuleProvider),
    Agent(Box<ResolvedPlainRuleAgent>),
}

#[derive(Clone)]
pub struct PreparedPlainRuleJudge {
    pub judge: JudgePermission,
    /// The ref every decision records: changes with the provider, sender, key binding, grant and
    /// limits.
    pub judge_config_ref: String,
    pub provider: PreparedPlainRuleProvider,
    /// Whether the daily budget is shared and survives restarts. Activation requires `true`.
    pub durable_budget: bool,
}

/// Why one call failed before or at the send. The judge reports each as `Unavailable`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainRuleSendRefused {
    DailyBudget,
    DisclosureRevoked,
    AgentHasTools,
    AgentNotOnAPlan,
}

impl PlainRuleSendRefused {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DailyBudget => "daily-budget",
            Self::DisclosureRevoked => "disclosure-revoked",
            Self::AgentHasTools => "agent-has-tools",
            Self::AgentNotOnAPlan => "agent-not-on-a-plan",
        }
    }
}

impl fmt::Display for PlainRuleSendRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "plain-rule send refused: {}", self.as_str())
    }
}

impl std::error::Error for PlainRuleSendRefused {}

impl From<PlainRuleSendRefused> for OrreryError {
    fn from(refused: PlainRuleSendRefused) -> Self {
        OrreryError::foreign(refused)
    }
}

/// A provider envelope around a verdict is larger than the verdict; still bounded.
const MAX_PROVIDER_RESPONSE_BYTES: i64 = 65_536;

/// `review.plainRules.judge` for a hosted provider, as the person writes it.
struct SelectedConfig<'a> {
    provider: Option<&'a Value>,
    /// The exact URL the key is pinned to (the secret's `destination`).
    destination: &'a str,
    /// The id of a `secrets:` entry pinned to `destination`.
    credential: &'a str,
    limits: SelectedLimits,
}

#[derive(Clone, Copy)]
pub(crate) struct SelectedLimits {
    /// Default 5000.
    pub(crate) timeout_ms: i64,
    /// Default 200. Counted per UTC day, reserved per call and never refunded, in the injected budget:
    /// committed and shared per key and destination with `daemon_judge_budget`.
    pub(crate) max_calls_per_day: i64,
}

impl SelectedLimits {
    /// The config's `limits`, with every default filled in.
    pub(crate) fn of(limits: Option<&Value>) -> Option<Self> {
        let empty = serde_json::Map::new();
        let limits = match limits {
            None => &empty,
            Some(limits) => limits.as_object()?,
        };
        if !only(limits, &["timeoutMs", "maxCallsPerDay"]) {
            return None;
        }
        let defaults = DEFAULT_PLAIN_RULE_LIMITS;
        Some(Self {
            timeout_ms: positive_or(limits.get("timeoutMs"), defaults.timeout_ms, 60_000)?,
            max_calls_per_day: positive_or(limits.get("maxCallsPerDay"), defaults.max_calls, 100_000)?,
        })
    }

    pub(crate) fn judge_limits(self) -> PlainRuleJudgeLimits {
        PlainRuleJudgeLimits {
            timeout_ms: self.timeout_ms,
            // The per-day budget is the call limit; this only bounds one prepared judge's lifetime.
            max_calls: number::MAX_SAFE_INTEGER,
            ..DEFAULT_PLAIN_RULE_LIMITS
        }
    }
}

fn select_config(config: Option<&Value>) -> Option<SelectedConfig<'_>> {
    let config = config?.as_object()?;
    let text = |key: &str| config.get(key)?.as_str().filter(|text| !text.is_empty());
    let destination = text("destination")?;
    let credential = text("credential").filter(|id| regexp!(r"^[A-Za-z0-9_.-]{1,128}$").test(id))?;
    let limits = SelectedLimits::of(config.get("limits"))?;
    if !only(config, &["provider", "destination", "credential", "limits"]) {
        return None;
    }
    Some(SelectedConfig {
        provider: config.get("provider"),
        destination,
        credential,
        limits,
    })
}

/// What preparation is given.
#[derive(Clone)]
pub struct PlainRuleJudgeServices {
    pub credentials: Rc<dyn JudgeCredentialService>,
    pub disclosure: Rc<dyn PlainRuleDisclosureService>,
    /// The daily call budget. Activation requires a qualified durable one, which only a reviewed
    /// daemon integration provides; `daemon_judge_budget` alone is shared and committed but reports
    /// that it is not durable.
    pub budget: Rc<dyn JudgeBudget>,
    /// Needed only by a judge on an agent's own sign-in: the configuration's agents, and how one is
    /// asked.
    pub agents: Option<PlainRuleAgents>,
    /// Tests inject the HTTPS request and the clock.
    pub fetch: Option<Rc<dyn Fetch>>,
    pub now: Option<JudgeClock>,
}

/// Explicit owner preparation of a plain-rule judge. Every missing or mismatched piece is refused,
/// with no permissive fallback. The returned judge is not registered anywhere.
///
/// `action_class` is the one class this judge decides. Each class has its own prompt, wire format and
/// disclosure grant, so a judge prepared for one is never used for another (#701 per-kind switches).
pub async fn prepare_plain_rule_judge(
    config: Option<&Value>,
    services: PlainRuleJudgeServices,
    signal: &AbortSignal,
    action_class: PlainRuleActionClass,
) -> std::result::Result<PreparedPlainRuleJudge, PlainRuleConnectionRefusal> {
    use PlainRuleConnectionRefusal as Refusal;
    if signal.aborted() {
        return Err(Refusal::Cancelled);
    }
    let PlainRuleJudgeServices {
        credentials,
        disclosure,
        budget,
        agents,
        fetch,
        now,
    } = services;
    let now = now.unwrap_or_else(system_clock);
    if is_plain_rule_agent_config(config) {
        return prepare_plain_rule_agent_judge(config, agents, disclosure, budget, now, signal, action_class).await;
    }
    let selected = select_config(config).ok_or(Refusal::IncompleteConfig)?;
    let destination = selected.destination;
    let max_calls_per_day = selected.limits.max_calls_per_day;

    // One normalized provider, resolved once. The disclosure query, the sender's key placement and
    // headers, and every request body all come from it, so the choice approved is the choice used.
    let provider = resolve_plain_rule_provider(selected.provider).ok_or(Refusal::ProviderInvalid)?;
    let sender = sender_for(&provider, destination, fetch).map_err(|_| Refusal::DestinationInvalid)?;
    if sender.destination() != destination {
        return Err(Refusal::DestinationInvalid);
    }
    let sender_version = sender.version().to_owned();

    // The key's binding: it must name this destination and be usable here. No value is read.
    let reference = judge_secret_ref(selected.credential);
    let binding = credentials.describe(&reference, signal).await;
    if signal.aborted() {
        return Err(Refusal::Cancelled);
    }
    let binding = binding
        .map_err(|_| Refusal::CredentialUnavailable)?
        .filter(|binding| binding.ref_id == reference.id)
        .ok_or(Refusal::CredentialBindingMissing)?;
    if binding.destination != destination {
        return Err(Refusal::CredentialDestinationMismatch);
    }
    if !binding.available {
        return Err(Refusal::CredentialUnavailable);
    }

    // The disclosure grant: the person's approval that actions may be sent to this destination for
    // judging.
    let provider_version = provider.version(action_class);
    let query = query_for(destination, provider_version.clone(), action_class);
    let grant = approved_grant(&*disclosure, &query, &*now, signal).await?;

    // The call budget, per UTC day, reserved before the key is leased and never refunded. Shared by
    // every judge using this key for this destination when the budget is durable
    // (`daemon_judge_budget`).
    let budget_key = judge_budget_key(destination, &reference.id);
    let durable_budget = budget.durable();
    // The sender, key binding, grant and budget fold into the transport version, which the judge's
    // config ref covers.
    let version = format!(
        "{PLAIN_RULE_CONNECTION_SCHEMA}:sha256:{}",
        sha256_text(&stringify(&json!([
            PLAIN_RULE_CONNECTION_SCHEMA,
            provider_version,
            sender_version,
            destination,
            reference.id,
            grant.reference,
            grant.revision,
            max_calls_per_day,
            budget_key,
            durable_budget,
        ])))
    );
    let delivery = Rc::new(Delivery {
        usage: JudgeCredentialUse {
            purpose: JUDGE_DISCLOSURE_PURPOSE.to_owned(),
            destination: destination.to_owned(),
            grant_ref: grant.reference.clone(),
        },
        reference,
        credentials,
        disclosure,
        budget,
        budget_key,
        max_calls_per_day,
        now,
        grant,
        sender,
    });
    let post = Rc::new(move |body: String, signal: AbortSignal| {
        let delivery = Rc::clone(&delivery);
        Box::pin(async move { delivery.post(body, signal).await }) as _
    });
    let (provider, transport) =
        create_plain_rule_provider_transport(selected.provider, post, action_class).ok_or(Refusal::ProviderInvalid)?;
    let transport = PlainRuleTransport { version, ..transport };
    let limits = selected.limits.judge_limits();
    Ok(PreparedPlainRuleJudge {
        judge_config_ref: plain_rule_judge_config_ref(&transport.version, &limits, action_class),
        judge: create_plain_rule_judge(PlainRuleJudgeOptions {
            limits,
            action_class,
            ..PlainRuleJudgeOptions::new(transport)
        }),
        provider: PreparedPlainRuleProvider::Hosted(provider),
        durable_budget,
    })
}

/// Everything one request is sent with, approved at preparation.
struct Delivery {
    reference: crate::connection::OpaqueCredentialRef,
    usage: JudgeCredentialUse,
    credentials: Rc<dyn JudgeCredentialService>,
    disclosure: Rc<dyn PlainRuleDisclosureService>,
    budget: Rc<dyn JudgeBudget>,
    budget_key: String,
    max_calls_per_day: i64,
    now: JudgeClock,
    grant: ApprovedGrant,
    sender: HttpsJudgeSender,
}

impl Delivery {
    fn unchanged(&self, state: Option<&PlainRuleGrantState>) -> bool {
        grant_unchanged(&self.grant, state, (self.now)())
    }

    async fn post(self: Rc<Self>, body: String, signal: AbortSignal) -> Result<String> {
        if !self.budget.reserve(&self.budget_key, self.max_calls_per_day).await {
            return Err(PlainRuleSendRefused::DailyBudget.into());
        }
        let handed_off = Rc::new(Cell::new(false));
        let before_handoff = {
            let (delivery, signal, handed_off) = (Rc::clone(&self), signal.clone(), Rc::clone(&handed_off));
            Box::pin(async move {
                let state = delivery.disclosure.current(&delivery.grant.reference, &signal).await?;
                if signal.aborted() || !delivery.unchanged(state.as_ref()) {
                    return Err(PlainRuleSendRefused::DisclosureRevoked.into());
                }
                handed_off.set(true);
                Ok(())
            })
        };
        let consume = {
            let (delivery, signal) = (Rc::clone(&self), signal.clone());
            Box::new(move |credential| {
                // The dispatch boundary, synchronous and in the turn that calls the sender: the awaited
                // recheck must have passed, the call must still be live, and the grant must still be the
                // approved, unexpired revision now.
                let sendable = handed_off.get()
                    && !signal.aborted()
                    && delivery
                        .disclosure
                        .current_now(&delivery.grant.reference)
                        .is_ok_and(|state| delivery.unchanged(state.as_ref()));
                Box::pin(async move {
                    if !sendable {
                        return Err(PlainRuleSendRefused::DisclosureRevoked.into());
                    }
                    let request = JudgeDelivery {
                        frame: body,
                        credential,
                        signal,
                        max_response_bytes: MAX_PROVIDER_RESPONSE_BYTES,
                    };
                    delivery.sender.send(request).await
                }) as _
            })
        };
        self.credentials
            .with_credential(&self.reference, &self.usage, &signal, consume, Some(before_handoff))
            .await
    }
}
