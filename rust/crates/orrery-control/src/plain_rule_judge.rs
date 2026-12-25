//! The daemon's wiring for the plain-rule review judge (#701, activation item 3a). It prepares one judge
//! per agent session from four owner-controlled pieces and hands it to the session as `judge_permission`:
//!
//! - the judge config, `review.plainRules`, from the configuration generation the run is bound to (#883
//!   pins a run to one), and only while the active generation still says the same: a run started under
//!   other judge settings gets no judge rather than either set silently;
//! - the key (a judge on one of the person's own agents has none, and asks it through
//!   [`crate::judge_agents`]), through the #336 secret lease bound to the run
//!   ([`SecretJudgeCredentials`], with the run owner's use decision and its synchronous form
//!   [`bind_secret_use`] at the hand-off);
//! - the owner's disclosure grant for that run ([`judge_disclosure`], #1038);
//! - the daemon's qualified durable budget ([`crate::judge_budget`], #1035).
//!
//! Fail closed. Any missing piece leaves the session without a judge, so its plain-language rules are not
//! consulted and the typed rules decide alone, as before. A judge is prepared only for a run in token mode
//! (loopback keeps no grants), on a local host, and only when the budget is durable.
//!
//! Bounded. Preparation stops when the run is cancelled (and the session is then not opened at all) or
//! when [`PLAIN_RULE_JUDGE_PREPARE_MS`] passes (the session opens without a judge).
//!
//! The fallback keeps every floor. A session that gets no judge opens with exactly the options it was
//! asked for: the typed deny and ask rules, the default policy and the human ask all stand, and nothing
//! the judge would only have added is replaced by an allow. A session already carrying a judge
//! (`judge_permission` or `judge_kinds`) is passed through untouched; this never substitutes one.
//!
//! Active as of the reviewed activation (#701). A session still gets a judge only when every piece above
//! is in place: the config names one, the key is usable, the run's owner holds the disclosure grant and
//! the budget is durable. Anything missing opens the session without one, and every call a plain-language
//! rule would cover goes to the person as before. [`PLAIN_RULE_JUDGE_ACTIVE`] is the build's switch: no
//! parameter or setting can turn it on or off.
//!
//! From packages/daemon/src/plain-rule-judge.ts.

use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::AuditSink;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::judge_disclosure::{JudgeDisclosureFor, judge_disclosure};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::resources::ResourceResolver;
use orrery_auth::secret_use::{
    CredentialAuthority, RunOwnerAuthority, SecretUseCheck, bind_secret_use, secret_use_authority,
};
use orrery_base::{AbortSignal, LocalBoxFuture, Promise, Result};
use orrery_contracts::agents::{JudgeKinds, JudgePermission};
use orrery_fetch::Fetch;
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_agent::{PlainRuleAgentService, PlainRuleAgents};
use orrery_judge::plain_rule_connection::{
    PlainRuleConnectionRefusal, PlainRuleJudgeServices, PreparedPlainRuleJudge, prepare_plain_rule_judge,
};
use orrery_judge::secret_credentials::{SecretJudgeCredentialOptions, SecretJudgeCredentials};
use orrery_model::{
    AgentSpec, HostSpec, OrreryConfig, OrreryConfigReview, OrreryConfigReviewPlainRules,
    OrreryConfigReviewPlainRulesExperimentalKinds, SecretsConfig,
};
use orrery_run::orchestrator::SessionFactory;

use crate::judge_budget::QualifiedJudgeBudget;
pub use crate::plain_rule_judge_session::PLAIN_RULE_JUDGE_PREPARE_MS;
use crate::plain_rule_judge_session::judged_session_factory;

/// Whether sessions are given a plain-rule judge at all. Changed only by a reviewed change to this line.
pub const PLAIN_RULE_JUDGE_ACTIVE: bool = true;

/// Why a session got no judge: a fixed code, never a value or a provider's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainRuleJudgeUnavailable {
    NotConfigured,
    /// A judge is configured, but `review.plainRules.enabled` is not `true`: the owner has not opted in.
    NotEnabled,
    NotLocal,
    BudgetUnavailable,
    BudgetNotDurable,
    RunNotAuthorized,
    /// The run is bound to no configuration generation, so there are no pinned judge settings.
    ConfigNotPinned,
    /// The run's pinned judge settings differ from the active generation's.
    ConfigChanged,
    /// Preparation ran past [`PLAIN_RULE_JUDGE_PREPARE_MS`].
    PrepareDeadline,
    /// `cancelled` is one of these.
    Refused(PlainRuleConnectionRefusal),
}

impl PlainRuleJudgeUnavailable {
    const CANCELLED: Self = Self::Refused(PlainRuleConnectionRefusal::Cancelled);

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not-configured",
            Self::NotEnabled => "not-enabled",
            Self::NotLocal => "not-local",
            Self::BudgetUnavailable => "budget-unavailable",
            Self::BudgetNotDurable => "budget-not-durable",
            Self::RunNotAuthorized => "run-not-authorized",
            Self::ConfigNotPinned => "config-not-pinned",
            Self::ConfigChanged => "config-changed",
            Self::PrepareDeadline => "prepare-deadline",
            Self::Refused(refusal) => refusal.as_str(),
        }
    }
}

impl From<PlainRuleConnectionRefusal> for PlainRuleJudgeUnavailable {
    fn from(refusal: PlainRuleConnectionRefusal) -> Self {
        Self::Refused(refusal)
    }
}

/// The config's name for an experimental class (`review.plainRules.experimental.kinds`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KindSwitch {
    Edits,
    McpCalls,
    Commands,
    NetworkHosts,
    OutsidePaths,
    Plans,
    Elicitations,
    IncomingPrompts,
}

impl KindSwitch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Edits => "edits",
            Self::McpCalls => "mcpCalls",
            Self::Commands => "commands",
            Self::NetworkHosts => "networkHosts",
            Self::OutsidePaths => "outsidePaths",
            Self::Plans => "plans",
            Self::Elicitations => "elicitations",
            Self::IncomingPrompts => "incomingPrompts",
        }
    }
}

/// One experimental class: its switch in the config, and its place among a session's judges.
struct Kind {
    name: KindSwitch,
    class: PlainRuleActionClass,
    on: fn(&OrreryConfigReviewPlainRulesExperimentalKinds) -> Option<bool>,
    judge: fn(&mut JudgeKinds) -> &mut Option<JudgePermission>,
}

const KIND_SWITCHES: [Kind; 8] = [
    Kind {
        name: KindSwitch::Edits,
        class: PlainRuleActionClass::Edit,
        on: |kinds| kinds.edits,
        judge: |kinds| &mut kinds.edit,
    },
    Kind {
        name: KindSwitch::McpCalls,
        class: PlainRuleActionClass::Mcp,
        on: |kinds| kinds.mcp_calls,
        judge: |kinds| &mut kinds.mcp,
    },
    Kind {
        name: KindSwitch::Commands,
        class: PlainRuleActionClass::Command,
        on: |kinds| kinds.commands,
        judge: |kinds| &mut kinds.command,
    },
    Kind {
        name: KindSwitch::NetworkHosts,
        class: PlainRuleActionClass::Network,
        on: |kinds| kinds.network_hosts,
        judge: |kinds| &mut kinds.network,
    },
    Kind {
        name: KindSwitch::OutsidePaths,
        class: PlainRuleActionClass::OutsidePath,
        on: |kinds| kinds.outside_paths,
        judge: |kinds| &mut kinds.outside_path,
    },
    Kind {
        name: KindSwitch::Plans,
        class: PlainRuleActionClass::Plan,
        on: |kinds| kinds.plans,
        judge: |kinds| &mut kinds.plan,
    },
    Kind {
        name: KindSwitch::Elicitations,
        class: PlainRuleActionClass::Elicitation,
        on: |kinds| kinds.elicitations,
        judge: |kinds| &mut kinds.elicitation,
    },
    Kind {
        name: KindSwitch::IncomingPrompts,
        class: PlainRuleActionClass::Prompt,
        on: |kinds| kinds.incoming_prompts,
        judge: |kinds| &mut kinds.prompt,
    },
];

/// The judges of one session.
#[derive(Clone)]
pub struct PreparedSessionJudge {
    /// For reads and searches.
    pub prepared: PreparedPlainRuleJudge,
    /// The experimental classes the config turns on (#701 per-kind switches), each prepared with its own
    /// disclosure grant. A class whose preparation failed is absent, and its calls take the existing path.
    pub kinds: JudgeKinds,
    /// Each class that was turned on but could not be prepared, and why.
    pub kinds_unavailable: Vec<(KindSwitch, PlainRuleJudgeUnavailable)>,
}

pub type PlainRuleJudgeForSession = std::result::Result<PreparedSessionJudge, PlainRuleJudgeUnavailable>;

/// What the source reads of the active generation's configuration. The default is that of a daemon that
/// has none.
#[derive(Clone, Debug, Default)]
pub struct PlainRuleJudgeConfig {
    /// `plainRules`, only to check the run's pinned settings still match it.
    pub review: Option<OrreryConfigReview>,
    /// For a judge on an agent's own sign-in (the grant covers how that agent is started).
    pub agents: Vec<AgentSpec>,
}

impl From<&OrreryConfig> for PlainRuleJudgeConfig {
    fn from(config: &OrreryConfig) -> Self {
        Self {
            review: config.review.clone(),
            agents: config.agents.clone(),
        }
    }
}

pub struct PlainRuleJudgeSourceOptions {
    /// The active generation's config (`ConfigurationGenerations::current`), never the boot config. Read
    /// again at each use.
    pub config: Rc<dyn Fn() -> PlainRuleJudgeConfig>,
    /// Asks the person's own agents ([`crate::judge_agents::JudgeAgents`]). Without it only a hosted judge
    /// is prepared.
    pub agents: Option<Rc<dyn PlainRuleAgentService>>,
    /// The daemon's qualified budget ([`crate::judge_budget::existing_judge_budget`]).
    pub budget: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<QualifiedJudgeBudget>>>,
    pub resolver: Rc<dyn ResourceResolver>,
    pub ownership: OwnershipStore,
    pub credentials: Rc<CredentialStore>,
    pub audit: Option<Rc<dyn AuditSink>>,
    /// Tests only: the request function the judge's sender uses (a deterministic provider stand-in).
    pub fetch: Option<Rc<dyn Fetch>>,
}

/// The `review` settings of the configuration generation a run is bound to.
#[derive(Clone, Debug, Default)]
pub struct PinnedReview {
    pub review: Option<OrreryConfigReview>,
}

/// The session a judge is prepared for.
#[derive(Clone, Debug)]
pub struct PlainRuleJudgeSession {
    pub run_id: String,
    pub agent_id: String,
    pub host: HostSpec,
    pub secrets: Option<SecretsConfig>,
    /// `None` when the run is bound to no configuration generation.
    pub pinned: Option<PinnedReview>,
}

#[async_trait(?Send)]
pub trait PlainRuleJudgeSource {
    /// Prepares the judge for one session of one run. Every refusal is an answer: the daemon's own source
    /// never fails, and a failure of another is no judge.
    ///
    /// `signal` is the run's cancellation combined with the preparation deadline.
    async fn prepare(&self, session: PlainRuleJudgeSession, signal: AbortSignal) -> Result<PlainRuleJudgeForSession>;
}

/// Token mode only: the run owner's current credentials decide the key's use and the disclosure.
pub fn plain_rule_judge_source(options: PlainRuleJudgeSourceOptions) -> Rc<dyn PlainRuleJudgeSource> {
    let PlainRuleJudgeSourceOptions {
        config,
        agents,
        budget,
        resolver,
        ownership,
        credentials,
        audit,
        fetch,
    } = options;
    let authority: Rc<dyn RunOwnerAuthority> = CredentialAuthority::new(resolver, ownership, credentials);
    Rc::new(OwnerJudgeSource {
        config,
        agents,
        budget,
        fetch,
        secret_use: secret_use_authority(Rc::clone(&authority), audit.clone()),
        disclosure_for: judge_disclosure(Rc::clone(&authority), audit),
        authority,
    })
}

struct OwnerJudgeSource {
    config: Rc<dyn Fn() -> PlainRuleJudgeConfig>,
    agents: Option<Rc<dyn PlainRuleAgentService>>,
    budget: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<QualifiedJudgeBudget>>>,
    fetch: Option<Rc<dyn Fetch>>,
    authority: Rc<dyn RunOwnerAuthority>,
    secret_use: SecretUseCheck,
    disclosure_for: JudgeDisclosureFor,
}

#[async_trait(?Send)]
impl PlainRuleJudgeSource for OwnerJudgeSource {
    async fn prepare(&self, session: PlainRuleJudgeSession, signal: AbortSignal) -> Result<PlainRuleJudgeForSession> {
        Ok(self.judge_for(session, &signal).await)
    }
}

impl OwnerJudgeSource {
    /// `review.plainRules` as active now.
    fn active_rules(&self) -> Option<OrreryConfigReviewPlainRules> {
        (self.config)().review?.plain_rules
    }

    async fn judge_for(&self, session: PlainRuleJudgeSession, signal: &AbortSignal) -> PlainRuleJudgeForSession {
        use PlainRuleJudgeUnavailable as Unavailable;
        if signal.aborted() {
            return Err(Unavailable::CANCELLED);
        }
        let Some(pinned) = &session.pinned else {
            // Nothing pinned to read: say so only when a judge is configured at all.
            return Err(match self.active_rules().and_then(|rules| rules.judge) {
                None => Unavailable::NotConfigured,
                Some(_) => Unavailable::ConfigNotPinned,
            });
        };
        let plain_rules = pinned.review.as_ref().and_then(|review| review.plain_rules.as_ref());
        let Some((plain_rules, judge)) = plain_rules.and_then(|rules| Some((rules, rules.judge.as_ref()?))) else {
            return Err(Unavailable::NotConfigured);
        };
        // The owner's explicit opt-in: without it nothing is prepared, read or sent.
        if plain_rules.enabled != Some(true) {
            return Err(Unavailable::NotEnabled);
        }
        // The run's own settings, and only while the active generation still has the same ones. Equal as
        // `isDeepStrictEqual` has it: key order does not count, a field left out is not one with a value.
        if self.active_rules().as_ref() != Some(plain_rules) {
            return Err(Unavailable::ConfigChanged);
        }
        // The judge's key is read, and its request sent, from the daemon's own machine.
        if !matches!(session.host, HostSpec::Local(_)) {
            return Err(Unavailable::NotLocal);
        }
        let QualifiedJudgeBudget::Durable { budget, .. } = until_aborted((self.budget)(), signal).await? else {
            return Err(Unavailable::BudgetUnavailable);
        };
        let run_id = session.run_id;
        let disclosure = until_aborted((self.disclosure_for)(run_id.clone()), signal).await?;
        let binding = {
            let (authority, run_id) = (Rc::clone(&self.authority), run_id.clone());
            async move { bind_secret_use(authority, &run_id).await }
        };
        let authorized_now = until_aborted(binding, signal).await?;
        let (secret_use, secrets) = (Rc::clone(&self.secret_use), session.secrets);
        let services = PlainRuleJudgeServices {
            credentials: Rc::new(SecretJudgeCredentials::new(SecretJudgeCredentialOptions {
                secrets: Rc::new(move || secrets.clone()),
                host: session.host,
                authorize: Rc::new(move |uses| secret_use(run_id.clone(), uses)),
                authorized_now,
                agent_id: session.agent_id,
                read: None,
            })),
            disclosure,
            budget,
            agents: self.agents.as_ref().map(|service| PlainRuleAgents {
                specs: (self.config)().agents,
                service: Rc::clone(service),
            }),
            fetch: self.fetch.clone(),
            now: None,
        };
        let prepare = async |class| {
            let prepared = prepare_plain_rule_judge(Some(judge), services.clone(), signal, class).await?;
            if prepared.durable_budget {
                Ok(prepared)
            } else {
                Err(Unavailable::BudgetNotDurable)
            }
        };
        let prepared = prepare(PlainRuleActionClass::Read).await?;
        // The experimental classes, each off unless the config turns it on, and each its own grant.
        let switches = plain_rules.experimental.as_ref().and_then(|it| it.kinds.as_ref());
        let mut kinds = JudgeKinds::default();
        let mut kinds_unavailable = Vec::new();
        for kind in KIND_SWITCHES {
            if switches.and_then(kind.on) != Some(true) {
                continue;
            }
            match prepare(kind.class).await {
                Ok(one) => *(kind.judge)(&mut kinds) = Some(one.judge),
                Err(reason) => kinds_unavailable.push((kind.name, reason)),
            }
        }
        if signal.aborted() {
            return Err(Unavailable::CANCELLED);
        }
        Ok(PreparedSessionJudge {
            prepared,
            kinds,
            kinds_unavailable,
        })
    }
}

/// What `work` gives, or `cancelled` as soon as `signal` aborts; `work` is left to settle alone. A failure
/// of it is a run that is not authorized.
async fn until_aborted<T: Clone + 'static>(
    work: impl Future<Output = Result<T>> + 'static,
    signal: &AbortSignal,
) -> std::result::Result<T, PlainRuleJudgeUnavailable> {
    match signal.race(Promise::start(work)).await {
        Err(_) => Err(PlainRuleJudgeUnavailable::CANCELLED),
        Ok(settled) => settled.map_err(|_| PlainRuleJudgeUnavailable::RunNotAuthorized),
    }
}

/// Why a session of a run got no judge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleJudgeUnavailableInfo {
    pub run_id: String,
    pub agent_id: String,
    pub reason: PlainRuleJudgeUnavailable,
    /// Set when one experimental class could not be prepared; the read judge was.
    pub kind: Option<KindSwitch>,
}

pub type PlainRuleJudgeUnavailableListener = Rc<dyn Fn(PlainRuleJudgeUnavailableInfo)>;

/// The session factory with the plain-rule judge bound to each session that can have one. Were
/// [`PLAIN_RULE_JUDGE_ACTIVE`] false it would return `open` unchanged: nothing prepared, read or sent.
/// `on_unavailable` hears why a session got no judge (for the log), never a value.
///
/// It is the only way to a session with a judge: what it wraps with is not public.
///
/// ```compile_fail,E0603
/// use orrery_control::plain_rule_judge_session::judged_session_factory;
/// ```
pub fn with_plain_rule_judge(
    open: Rc<dyn SessionFactory>,
    source: Rc<dyn PlainRuleJudgeSource>,
    on_unavailable: Option<PlainRuleJudgeUnavailableListener>,
) -> Rc<dyn SessionFactory> {
    // Read once, here: there is no parameter or setting that turns it on.
    if !PLAIN_RULE_JUDGE_ACTIVE {
        return open;
    }
    judged_session_factory(open, source, on_unavailable)
}
