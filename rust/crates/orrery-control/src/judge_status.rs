//! `judge.status` (#701): where the plain-language rule judge's setup stands, for the app's setup
//! checklist. Read-only: it creates no budget, takes no lock, reads no key and sends nothing. It answers
//! from the active generation's configuration (as the judge itself checks a run's pinned settings
//! against), the caller's own current credentials, and a read-only inspection of the budget.
//!
//! A grant row says whether one of the caller's current credentials holds the disclosure entry the judge
//! would ask for that kind, as configured now. It does not look at a credential's workflow scope: a run
//! whose workflow a grant does not cover still gets no judge.
//!
//! From packages/daemon/src/judge-status.ts.

use std::ffi::OsString;
use std::rc::Rc;

use orrery_acp::ask_agent::{AgentAskRoute, ask_route_runs_on};
use orrery_auth::principal::{Principal, PrincipalKind, disclosure_grant_entry};
use orrery_base::{AbortSignal, OrreryError, Result};
use orrery_judge::connection::JudgeCredentialService;
use orrery_judge::judge_budget::JudgeBudgetState;
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_agent::{
    ResolvedPlainRuleAgent, plain_rule_agent_may_allow, plain_rule_agent_of, plain_rule_agent_route_on,
};
use orrery_judge::plain_rule_connection::plain_rule_disclosure_query;
use orrery_judge::secret_credentials::{SecretJudgeCredentialOptions, SecretJudgeCredentials, judge_secret_ref};
use orrery_model::{
    AgentSpec, HostSpec, OrreryConfig, OrreryConfigReview, OrreryConfigReviewPlainRulesExperimentalKinds,
    SecretDefinition, SecretsConfig, SshHost,
};
use orrery_protocol::{
    JudgeBudgetStatus, JudgeBudgetStatusReady, JudgeBudgetStatusRefused, JudgeBudgetStatusUninitialized,
    JudgeBudgetStatusUnsupported, JudgeBudgetStatusUnsupportedReason, JudgeConfigStatus, JudgeConfigStatusAgent,
    JudgeConfigStatusAgentRoute, JudgeConfigStatusConfigured, JudgeConfigStatusConfiguredKey, JudgeConfigStatusInvalid,
    JudgeConfigStatusNone, JudgeGrantStatus, JudgeGrantStatusKind, JudgeStatusResult, JudgeStatusResultAuth,
};
use orrery_sys::os;
use serde_json::Value;

use crate::judge_budget::{JudgeBudgetInspection, JudgeBudgetUnavailableReason};
/// Stand-in until `plain_rule_judge` has it.
const PLAIN_RULE_JUDGE_ACTIVE: bool = true;

/// The config switch that turns a kind on.
type Switch = fn(&OrreryConfigReviewPlainRulesExperimentalKinds) -> Option<bool>;

/// Each kind, its action class, and its switch (`Reads` needs none).
const KINDS: [(JudgeGrantStatusKind, PlainRuleActionClass, Option<Switch>); 9] = {
    use {JudgeGrantStatusKind as Kind, PlainRuleActionClass as Class};
    [
        (Kind::Reads, Class::Read, None),
        (Kind::Edits, Class::Edit, Some(|on| on.edits)),
        (Kind::McpCalls, Class::Mcp, Some(|on| on.mcp_calls)),
        (Kind::Commands, Class::Command, Some(|on| on.commands)),
        (Kind::NetworkHosts, Class::Network, Some(|on| on.network_hosts)),
        (Kind::OutsidePaths, Class::OutsidePath, Some(|on| on.outside_paths)),
        (Kind::Plans, Class::Plan, Some(|on| on.plans)),
        (Kind::Elicitations, Class::Elicitation, Some(|on| on.elicitations)),
        (Kind::IncomingPrompts, Class::Prompt, Some(|on| on.incoming_prompts)),
    ]
};

/// What the status reads of the active generation's configuration. The default is that of a daemon
/// that has none.
#[derive(Clone, Copy, Debug, Default)]
pub struct JudgeStatusConfig<'a> {
    pub review: Option<&'a OrreryConfigReview>,
    pub agents: &'a [AgentSpec],
    pub secrets: Option<&'a SecretsConfig>,
    pub hosts: &'a [HostSpec],
}

impl<'a> From<&'a OrreryConfig> for JudgeStatusConfig<'a> {
    fn from(config: &'a OrreryConfig) -> Self {
        Self {
            review: config.review.as_ref(),
            agents: &config.agents,
            secrets: config.secrets.as_ref(),
            hosts: &config.hosts,
        }
    }
}

impl<'a> JudgeStatusConfig<'a> {
    /// `review.plainRules.judge`, valid or not.
    fn judge(&self) -> Option<&'a Value> {
        self.review?.plain_rules.as_ref()?.judge.as_ref()
    }
}

/// The caller's current credentials.
#[derive(Clone, Copy, Debug)]
pub enum JudgeStatusAuth<'a> {
    /// `principals` is what `CredentialStore::current_for_principal` answers for `principal`.
    Token {
        principal: &'a str,
        principals: &'a [Principal],
    },
    /// Keeps none.
    Loopback,
}

/// `process.platform` and `process.arch`, as Node names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgeStatusMachine<'a> {
    pub platform: &'a str,
    pub arch: &'a str,
}

impl Default for JudgeStatusMachine<'_> {
    /// The daemon's own.
    fn default() -> Self {
        Self {
            platform: os::PLATFORM,
            arch: os::ARCH,
        }
    }
}

pub struct JudgeStatusInputs<'a> {
    pub config: JudgeStatusConfig<'a>,
    /// Whether the configured key could be used and is there now ([`judge_key_status`]), or `Withheld`
    /// when the caller may not see that secret reference (`secrets.read` and its grant).
    pub key: JudgeKeyStatus,
    pub auth: JudgeStatusAuth<'a>,
    pub budget: &'a JudgeBudgetInspection,
    /// The daemon's own machine, unless a test names another.
    pub machine: JudgeStatusMachine<'a>,
}

pub fn judge_status(inputs: &JudgeStatusInputs<'_>) -> JudgeStatusResult {
    let (auth, principal, principals) = match inputs.auth {
        JudgeStatusAuth::Token { principal, principals } => {
            (JudgeStatusResultAuth::Token, Some(principal.to_owned()), principals)
        }
        JudgeStatusAuth::Loopback => (JudgeStatusResultAuth::Loopback, None, &[][..]),
    };
    let plain_rules = inputs.config.review.and_then(|review| review.plain_rules.as_ref());
    let (config, grants) = match inputs.config.judge() {
        None => (JudgeConfigStatusNone {}.into(), Vec::new()),
        Some(judge) => match config_status(judge, inputs) {
            None => (JudgeConfigStatusInvalid {}.into(), Vec::new()),
            Some(config) => {
                let experimental = plain_rules.and_then(|rules| rules.experimental.as_ref());
                let switches = experimental.and_then(|experimental| experimental.kinds.as_ref());
                let agents = inputs.config.agents;
                (config, grant_rows(judge, agents, switches, principals))
            }
        },
    };
    JudgeStatusResult {
        principal,
        ..JudgeStatusResult::new(
            PLAIN_RULE_JUDGE_ACTIVE,
            plain_rules.is_some_and(|rules| rules.enabled == Some(true)),
            config,
            auth,
            grants,
            budget_status(inputs.budget),
        )
    }
}

/// `None` for a judge that could not be asked as configured.
fn config_status(judge: &Value, inputs: &JudgeStatusInputs<'_>) -> Option<JudgeConfigStatus> {
    let agents = inputs.config.agents;
    let agent = plain_rule_agent_of(Some(judge), agents);
    let read = plain_rule_disclosure_query(Some(judge), PlainRuleActionClass::Read, agents)?;
    let provider = judge.pointer("/provider/kind")?.as_str()?;
    if let Some(agent) = agent {
        return Some(agent_status(agent, inputs.machine).into());
    }
    Some(JudgeConfigStatus::Configured(JudgeConfigStatusConfigured {
        provider: provider.to_owned(),
        destination: read.destination,
        credential: judge.get("credential")?.as_str()?.to_owned(),
        key: inputs.key,
    }))
}

fn agent_status(agent: ResolvedPlainRuleAgent, machine: JudgeStatusMachine<'_>) -> JudgeConfigStatusAgent {
    let route = match agent.kind {
        AgentAskRoute::ClaudeAgentSdk => JudgeConfigStatusAgentRoute::ClaudeAgentSdk,
        AgentAskRoute::CodexAppServer => JudgeConfigStatusAgentRoute::CodexAppServer,
        AgentAskRoute::Acp => JudgeConfigStatusAgentRoute::Acp,
    };
    JudgeConfigStatusAgent {
        route,
        agent: agent.agent,
        model: agent.model,
        route_on: plain_rule_agent_route_on(agent.kind),
        platform_unsupported: !ask_route_runs_on(agent.kind, machine.platform, machine.arch),
        may_allow_reads: plain_rule_agent_may_allow(agent.kind, PlainRuleActionClass::Read),
    }
}

fn grant_rows(
    judge: &Value,
    agents: &[AgentSpec],
    switches: Option<&OrreryConfigReviewPlainRulesExperimentalKinds>,
    principals: &[Principal],
) -> Vec<JudgeGrantStatus> {
    let held = || principals.iter().filter(|p| p.kind == PrincipalKind::Credential);
    let row = |(kind, action_class, switch): (_, _, Option<Switch>)| {
        let query = plain_rule_disclosure_query(Some(judge), action_class, agents);
        let granted = query.is_some_and(|query| {
            held().any(|p| {
                let entry = disclosure_grant_entry(
                    p.disclosures.as_ref(),
                    &query.purpose,
                    &query.destination,
                    &query.provider_version,
                    &query.request_schema,
                );
                entry.is_some()
            })
        });
        JudgeGrantStatus {
            kind,
            enabled: switch.is_none_or(|on| switches.and_then(on) == Some(true)),
            granted,
        }
    };
    KINDS.into_iter().map(row).collect()
}

fn budget_status(inspection: &JudgeBudgetInspection) -> JudgeBudgetStatus {
    match inspection {
        JudgeBudgetInspection::Unavailable { reason } => {
            let reason = match reason {
                JudgeBudgetUnavailableReason::Platform => JudgeBudgetStatusUnsupportedReason::Platform,
                JudgeBudgetUnavailableReason::Workspace => JudgeBudgetStatusUnsupportedReason::Workspace,
                JudgeBudgetUnavailableReason::Store => JudgeBudgetStatusUnsupportedReason::Store,
                JudgeBudgetUnavailableReason::Anchor => JudgeBudgetStatusUnsupportedReason::Anchor,
                JudgeBudgetUnavailableReason::NotSeparate => JudgeBudgetStatusUnsupportedReason::NotSeparate,
            };
            JudgeBudgetStatusUnsupported { reason }.into()
        }
        JudgeBudgetInspection::Eligible { budget, .. } => match budget {
            JudgeBudgetState::Uninitialized => JudgeBudgetStatusUninitialized {}.into(),
            JudgeBudgetState::Ready { first_day_spent, .. } => JudgeBudgetStatusReady {
                first_day_spent: *first_day_spent,
            }
            .into(),
            JudgeBudgetState::Refused { .. } => JudgeBudgetStatusRefused {}.into(),
        },
    }
}

/// The protocol's `JudgeKeyState`.
pub type JudgeKeyStatus = JudgeConfigStatusConfiguredKey;

/// Whether the judge's key could be used, and whether it is there now, without reading or keeping it and
/// without contacting the provider. Usability is the runtime's own metadata check
/// (`SecretJudgeCredentials::describe`, as preparation runs it): the reference exists, is pinned to this
/// judge's destination, is an environment variable read on a local host, and shares its source with no
/// other pinned reference. Only a usable reference is then checked for presence (set and non-empty).
/// Never called for a caller who may not see the reference.
///
/// `env` is the daemon's own environment: `|name| std::env::var_os(name)`.
pub async fn judge_key_status(
    config: JudgeStatusConfig<'_>,
    env: impl Fn(&str) -> Option<OsString>,
) -> Result<JudgeKeyStatus> {
    let judge = config.judge();
    let credential = judge.and_then(|judge| judge.get("credential")?.as_str());
    let query = plain_rule_disclosure_query(judge, PlainRuleActionClass::Read, &[]);
    let (Some(credential), Some(query)) = (credential, query) else {
        return Ok(JudgeKeyStatus::NotFound);
    };
    let Some((secrets, def)) = config.secrets.and_then(|all| Some((all, all.get(credential)?))) else {
        return Ok(JudgeKeyStatus::NotFound);
    };
    // The judge reads its key on a local host; a reference bound elsewhere is unusable, not probed.
    let host = config.hosts.iter().find(|host| host.id() == def.host()).cloned();
    let host = host.unwrap_or_else(|| SshHost::new(def.host().to_owned(), String::new()).into());
    let catalog = secrets.clone();
    let service = SecretJudgeCredentials::new(SecretJudgeCredentialOptions {
        secrets: Rc::new(move || Some(catalog.clone())),
        host,
        authorize: Rc::new(|_| Box::pin(async { Err(OrreryError::plain("judge.status never authorizes a use")) })),
        authorized_now: Rc::new(|_| false),
        agent_id: "judge-status".to_owned(),
        read: None,
    });
    let binding = service
        .describe(&judge_secret_ref(credential), &AbortSignal::never())
        .await?;
    let Some(binding) = binding else {
        return Ok(JudgeKeyStatus::NotFound);
    };
    if binding.destination != query.destination {
        return Ok(JudgeKeyStatus::DestinationMismatch);
    }
    let SecretDefinition::Env(secret) = def else {
        return Ok(JudgeKeyStatus::Unusable);
    };
    if !binding.available {
        return Ok(JudgeKeyStatus::Unusable);
    }
    Ok(if env(&secret.name).is_some_and(|value| !value.is_empty()) {
        JudgeKeyStatus::Present
    } else {
        JudgeKeyStatus::Missing
    })
}
