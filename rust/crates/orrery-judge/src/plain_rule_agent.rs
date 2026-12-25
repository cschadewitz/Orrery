//! A plain-language rule judge on an agent the person already has (#701): the question goes to Claude
//! Code, Codex or an ACP agent on its own sign-in, instead of to an https destination with a key
//! ([`crate::plain_rule_connection`]).
//!
//! ```yaml
//! review.plainRules.judge:
//!   provider: { kind: claude-agent-sdk, agent: claude, model: claude-haiku-5-5 }   # or codex-app-server, acp
//!   limits: { timeoutMs: 5000, maxCallsPerDay: 200 }
//! ```
//!
//! `kind` must be the named agent's `driver`, and the Claude and Codex kinds need their experimental
//! feature on: it is checked at preparation and again in the turn the question is handed to the agent.
//!
//! Whose bill: a Claude or Codex question goes only to a session that says it is on the person's plan.
//! ACP cannot say, so an ACP judge must accept that in its config (`billing: unverified`).
//!
//! What an answer can do:
//! - Claude, for reads and searches: what the hosted judge may. The session a question goes to must
//!   say it has no tools of its own, or it is sent nothing.
//! - Everything else is advice, and the person answers: Codex and ACP agents keep their tools, so a
//!   poisoned question might have made one act before Orrery dropped the answer, and the other classes
//!   on Claude are not proven.
//!
//! Consent and limits are the hosted judge's. The grant names the route and agent
//! (`agent:<kind>:<id>`) in place of the destination, and its provider version covers the prompt,
//! schema, model, effort and how the agent is started (command, arguments, `env`). The daily budget is
//! reserved before a question, and the grant is rechecked before it and again, synchronously, as it is
//! handed over.
//!
//! From packages/agents/src/review-judge/plain-rule-agent.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::ask_agent::{AgentAskAccount, AgentAskRoute, AskedSession, ask_route, askable_agent};
use orrery_base::{AbortSignal, JsonObject, Result, json};
use orrery_core::features::feature_enabled;
use orrery_js::json::stringify;
use orrery_js::{regexp, string};
use orrery_model::{AgentSpec, EnvValue};
use serde_json::Value;

use crate::judge_budget::{JudgeBudget, JudgeClock, judge_budget_key};
use crate::plain_rule::{
    PlainRuleActionClass, PlainRuleJudgeOptions, PlainRuleTransport, create_plain_rule_judge,
    plain_rule_judge_config_ref,
};
use crate::plain_rule_connection::{
    PlainRuleConnectionRefusal, PlainRuleDisclosureQuery, PlainRuleDisclosureService, PlainRuleGrantState,
    PlainRuleSendRefused, PreparedPlainRuleJudge, PreparedPlainRuleProvider, SelectedLimits, query_for,
};
use crate::plain_rule_grant::{ApprovedGrant, approved_grant, grant_unchanged};
use crate::plain_rule_providers::{
    PLAIN_RULE_OUTPUT_SCHEMA, PLAIN_RULE_PROMPT_VERSION, only, plain_rule_system_prompt, plain_rule_verdict_text,
    sha256_text,
};

const AGENT_ASK_VERSION: &str = "plain-rule-agent/v1";
/// These agents take no output format, or only a hint of one, and like to dress an answer up.
const JUST_JSON: &str = "Reply with the JSON object alone: no other words, and no code fence.";

/// `review.plainRules.judge.provider`, naming one of the configuration's own agents.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPlainRuleAgent {
    pub kind: AgentAskRoute,
    pub agent: String,
    /// By the id the agent offers it under. Required except for `acp`, where an agent may offer no
    /// choice.
    pub model: Option<String>,
    /// By the id the agent offers it under. Default: the agent's own.
    pub effort: Option<String>,
    /// `billing: unverified`. `acp` only, and required there: the person accepts that Orrery cannot
    /// tell whether a question goes on a plan or on an API key. The other kinds are asked only on a
    /// plan.
    pub billing_unverified: bool,
    pub spec: AgentSpec,
}

/// One question's fixed part: what a running agent can be kept ready for.
#[derive(Clone, Debug, PartialEq)]
pub struct PlainRuleAgentSetup {
    pub spec: AgentSpec,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub system: String,
    pub schema: JsonObject,
    /// The agent must be on the person's plan: one that is not is stopped as it starts.
    pub on_a_plan: bool,
}

/// Gets the very session the question is handed to, in that turn; a refusal there sends nothing.
pub type BeforeAsk = Box<dyn FnOnce(&AskedSession) -> Result<()>>;

/// How the agents are asked: the daemon's pool of running ones.
#[async_trait(?Send)]
pub trait PlainRuleAgentService {
    /// Starts the agent ahead of a first question.
    fn warm(&self, setup: &Rc<PlainRuleAgentSetup>);
    async fn ask(
        &self,
        setup: &Rc<PlainRuleAgentSetup>,
        text: &str,
        signal: &AbortSignal,
        before_send: BeforeAsk,
    ) -> Result<String>;
}

/// The configuration's agents, and how one is asked.
#[derive(Clone)]
pub struct PlainRuleAgents {
    pub specs: Vec<AgentSpec>,
    pub service: Rc<dyn PlainRuleAgentService>,
}

fn is_name(name: &str) -> bool {
    regexp!(r"^[A-Za-z0-9][A-Za-z0-9._:/@[\]-]{0,127}$").test(name)
}

/// Whether a judge config asks for one of these kinds, valid or not.
pub fn is_plain_rule_agent_config(config: Option<&Value>) -> bool {
    kind_of(config).is_some()
}

fn kind_of(config: Option<&Value>) -> Option<AgentAskRoute> {
    let provider = config?.as_object()?.get("provider")?.as_object()?;
    AgentAskRoute::parse(provider.get("kind")?.as_str()?)
}

/// Whether the route's experimental feature is on in this process; ACP has none, so naming it is the
/// setting.
pub fn plain_rule_agent_route_on(kind: AgentAskRoute) -> bool {
    match kind {
        AgentAskRoute::ClaudeAgentSdk | AgentAskRoute::CodexAppServer => feature_enabled(kind.as_str()),
        AgentAskRoute::Acp => true,
    }
}

/// Whether a covered verdict may allow a call, rather than advise the person.
pub fn plain_rule_agent_may_allow(kind: AgentAskRoute, action_class: PlainRuleActionClass) -> bool {
    kind == AgentAskRoute::ClaudeAgentSdk && action_class == PlainRuleActionClass::Read
}

fn select(
    config: Option<&Value>,
    agents: &[AgentSpec],
) -> std::result::Result<(ResolvedPlainRuleAgent, SelectedLimits), PlainRuleConnectionRefusal> {
    use PlainRuleConnectionRefusal::{AgentUnusable, IncompleteConfig, ProviderInvalid};
    let config = config
        .and_then(Value::as_object)
        .filter(|config| only(config, &["provider", "limits"]))
        .ok_or(IncompleteConfig)?;
    let provider = config
        .get("provider")
        .and_then(Value::as_object)
        .ok_or(IncompleteConfig)?;
    // Null limits are no limits here.
    let limits = config.get("limits").filter(|limits| !limits.is_null());
    let limits = SelectedLimits::of(limits).ok_or(IncompleteConfig)?;

    if !only(provider, &["kind", "agent", "model", "effort", "billing"]) {
        return Err(ProviderInvalid);
    }
    let text = |key: &str| provider.get(key).and_then(Value::as_str);
    // A field left out, or a name; any other value is refused.
    let name = |key: &str| match provider.get(key) {
        None => Ok(None),
        Some(value) => match value.as_str().filter(|name| is_name(name)) {
            Some(name) => Ok(Some(name.to_owned())),
            None => Err(ProviderInvalid),
        },
    };
    let kind = text("kind").and_then(AgentAskRoute::parse).ok_or(ProviderInvalid)?;
    let agent = text("agent").filter(|agent| !agent.is_empty()).ok_or(ProviderInvalid)?;
    let (model, effort) = (name("model")?, name("effort")?);
    let acp = kind == AgentAskRoute::Acp;
    // Left to the agent, the model could change to any other without a new grant.
    if model.is_none() && !acp {
        return Err(ProviderInvalid);
    }
    let billing = provider.get("billing");
    if acp != billing.is_some_and(|billing| billing == "unverified") || !acp && billing.is_some() {
        return Err(ProviderInvalid);
    }

    let spec = agents
        .iter()
        .find(|spec| spec.id == agent)
        .filter(|spec| ask_route(spec) == kind)
        .and_then(|spec| askable_agent(spec).ok())
        .ok_or(AgentUnusable)?;
    let resolved = ResolvedPlainRuleAgent {
        kind,
        agent: agent.to_owned(),
        model,
        effort,
        billing_unverified: acp,
        spec,
    };
    Ok((resolved, limits))
}

fn system_for(action_class: PlainRuleActionClass) -> String {
    format!("{}\n{JUST_JSON}", plain_rule_system_prompt(action_class))
}

fn provider_version(p: &ResolvedPlainRuleAgent, action_class: PlainRuleActionClass) -> String {
    let mut env: Vec<(&String, &EnvValue)> = p.spec.env.iter().collect();
    env.sort_by(|(a, _), (b, _)| string::compare(a, b));
    let fields = json!([
        AGENT_ASK_VERSION,
        PLAIN_RULE_PROMPT_VERSION,
        system_for(action_class),
        *PLAIN_RULE_OUTPUT_SCHEMA,
        if plain_rule_agent_may_allow(p.kind, action_class) {
            "may-allow"
        } else {
            "advice"
        },
        [
            Some(p.kind.as_str()),
            Some(p.agent.as_str()),
            p.model.as_deref(),
            p.effort.as_deref(),
            Some(if p.billing_unverified { "unverified" } else { "plan" }),
        ],
        // The program the question goes to, and what points it at an account or an endpoint.
        [p.spec.command, p.spec.args, env],
    ]);
    format!("plain-rule-provider/v1:sha256:{}", sha256_text(&stringify(&fields)))
}

fn agent_query(p: &ResolvedPlainRuleAgent, action_class: PlainRuleActionClass) -> PlainRuleDisclosureQuery {
    query_for(
        &format!("agent:{}:{}", p.kind.as_str(), p.agent),
        provider_version(p, action_class),
        action_class,
    )
}

/// What `plain_rule_disclosure_query` answers for these kinds.
pub(crate) fn plain_rule_agent_disclosure_query(
    config: Option<&Value>,
    action_class: PlainRuleActionClass,
    agents: &[AgentSpec],
) -> Option<PlainRuleDisclosureQuery> {
    let (provider, _) = select(config, agents).ok()?;
    Some(agent_query(&provider, action_class))
}

/// The agent a valid config names, for a person to read; `None` when it names none that can be asked.
pub fn plain_rule_agent_of(config: Option<&Value>, agents: &[AgentSpec]) -> Option<ResolvedPlainRuleAgent> {
    kind_of(config)?;
    Some(select(config, agents).ok()?.0)
}

/// What `prepare_plain_rule_judge` does for these kinds. Every missing piece is refused.
pub(crate) async fn prepare_plain_rule_agent_judge(
    config: Option<&Value>,
    agents: Option<PlainRuleAgents>,
    disclosure: Rc<dyn PlainRuleDisclosureService>,
    budget: Rc<dyn JudgeBudget>,
    now: JudgeClock,
    signal: &AbortSignal,
    action_class: PlainRuleActionClass,
) -> std::result::Result<PreparedPlainRuleJudge, PlainRuleConnectionRefusal> {
    let PlainRuleAgents { specs, service } = agents.ok_or(PlainRuleConnectionRefusal::IncompleteConfig)?;
    let (provider, limits) = select(config, &specs)?;
    if !plain_rule_agent_route_on(provider.kind) {
        return Err(PlainRuleConnectionRefusal::AgentRouteOff);
    }

    let query = agent_query(&provider, action_class);
    let grant = approved_grant(&*disclosure, &query, &*now, signal).await?;

    let may_allow = plain_rule_agent_may_allow(provider.kind, action_class);
    let budget_key = judge_budget_key(&query.destination, "agent-sign-in");
    let setup = Rc::new(PlainRuleAgentSetup {
        spec: provider.spec.clone(),
        model: provider.model.clone(),
        effort: provider.effort.clone(),
        system: system_for(action_class),
        schema: PLAIN_RULE_OUTPUT_SCHEMA.clone(),
        on_a_plan: !provider.billing_unverified,
    });
    let durable_budget = budget.durable();
    let version = sha256_text(&stringify(&json!([
        query.destination,
        query.provider_version,
        grant.reference,
        grant.revision,
        limits.max_calls_per_day,
        budget_key,
        durable_budget,
    ])));
    let asking = Rc::new(Asking {
        kind: provider.kind,
        may_allow,
        setup: Rc::clone(&setup),
        service: Rc::clone(&service),
        disclosure,
        budget,
        budget_key,
        max_calls_per_day: limits.max_calls_per_day,
        now,
        grant,
    });
    let transport = PlainRuleTransport {
        version: format!("{AGENT_ASK_VERSION}:sha256:{version}"),
        send: Rc::new(move |frame, signal| {
            let asking = Rc::clone(&asking);
            Box::pin(async move { asking.send(frame, signal).await })
        }),
    };
    let limits = limits.judge_limits();
    service.warm(&setup);
    Ok(PreparedPlainRuleJudge {
        judge_config_ref: plain_rule_judge_config_ref(&transport.version, &limits, action_class),
        judge: create_plain_rule_judge(PlainRuleJudgeOptions {
            transport,
            limits,
            action_class,
            advice_only: !may_allow,
        }),
        provider: PreparedPlainRuleProvider::Agent(Box::new(provider)),
        durable_budget,
    })
}

/// Everything one question is asked with, approved at preparation.
struct Asking {
    kind: AgentAskRoute,
    may_allow: bool,
    setup: Rc<PlainRuleAgentSetup>,
    service: Rc<dyn PlainRuleAgentService>,
    disclosure: Rc<dyn PlainRuleDisclosureService>,
    budget: Rc<dyn JudgeBudget>,
    budget_key: String,
    max_calls_per_day: i64,
    now: JudgeClock,
    grant: ApprovedGrant,
}

impl Asking {
    fn check(&self, state: Option<&PlainRuleGrantState>, signal: &AbortSignal) -> Result<()> {
        if signal.aborted()
            || !plain_rule_agent_route_on(self.kind)
            || !grant_unchanged(&self.grant, state, (self.now)())
        {
            return Err(PlainRuleSendRefused::DisclosureRevoked.into());
        }
        Ok(())
    }

    async fn send(self: Rc<Self>, frame: String, signal: AbortSignal) -> Result<String> {
        if !self.budget.reserve(&self.budget_key, self.max_calls_per_day).await {
            return Err(PlainRuleSendRefused::DailyBudget.into());
        }
        let state = self.disclosure.current(&self.grant.reference, &signal).await?;
        self.check(state.as_ref(), &signal)?;
        let before_send: BeforeAsk = {
            let (asking, signal) = (Rc::clone(&self), signal.clone());
            Box::new(move |session| {
                if asking.setup.on_a_plan && session.account != AgentAskAccount::Plan {
                    return Err(PlainRuleSendRefused::AgentNotOnAPlan.into());
                }
                if asking.may_allow && !session.own_tools_none {
                    return Err(PlainRuleSendRefused::AgentHasTools.into());
                }
                // Again: the agent may still have been starting since the check above.
                let state = asking.disclosure.current_now(&asking.grant.reference)?;
                asking.check(state.as_ref(), &signal)
            })
        };
        let answer = self.service.ask(&self.setup, &frame, &signal, before_send).await?;
        plain_rule_verdict_text(string::trim(&answer)).map_err(orrery_base::OrreryError::foreign)
    }
}
