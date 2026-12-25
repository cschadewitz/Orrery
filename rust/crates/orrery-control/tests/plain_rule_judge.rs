//! #701 item 3a: the daemon prepares a plain-rule judge per session from the judge config, the run owner's
//! key and disclosure grant, and the qualified budget. From packages/daemon/test/plain-rule-judge-701.test.ts,
//! with the judge on an agent of packages/daemon/test/judge-agents-701.test.ts. No network: preparation reads
//! no key and sends nothing, and the providers and agents that are asked are fakes.
//!
//! The factory is tested through `with_plain_rule_judge`, with its real deadline on stopped time.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_acp::ask_agent::{AgentAskAccount, AgentAskFailed, AskStep, AskedSession, ask_failure};
use orrery_auth::audit::{AuditEvent, AuditOutcome, AuditRecord, AuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{DisclosureGrantEntry, Grant, PresetName, ReviewJudge, SecretGrant};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{
    AbortController, AbortSignal, ErrorCode, Json, LocalBoxFuture, OrreryError, Promise, Resolver, Result, json,
};
use orrery_contracts::agents::{
    AgentHost, AgentSession, JudgeKinds, JudgePermission, OpenSessionOptions, PlainRuleAction, PlainRuleCandidate,
    PlainRuleJudgeInput, PlainRuleOutcome, PlainRuleRestrictions, PlainRuleVerdict,
};
use orrery_control::judge_agents::{AgentAnswer, AgentAsker, JudgeAgents, JudgeAgentsOptions};
use orrery_control::judge_budget::{
    JudgeBudgetUnavailableReason, OwnerJudgeBudget, QualifiedJudgeBudget, QualifiedJudgeBudgetReason,
};
use orrery_control::plain_rule_judge::{
    KindSwitch, PLAIN_RULE_JUDGE_ACTIVE, PLAIN_RULE_JUDGE_PREPARE_MS, PinnedReview, PlainRuleJudgeConfig,
    PlainRuleJudgeForSession, PlainRuleJudgeSession, PlainRuleJudgeSource, PlainRuleJudgeSourceOptions,
    PlainRuleJudgeUnavailable, PlainRuleJudgeUnavailableInfo, PreparedSessionJudge, plain_rule_judge_source,
    with_plain_rule_judge,
};
use orrery_fetch::{Fetch, Request, Response};
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, parse, stringify};
use orrery_judge::judge_budget::{JudgeBudget, JudgeBudgetInitResult};
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_agent::{BeforeAsk, PlainRuleAgentService, PlainRuleAgentSetup};
use orrery_judge::plain_rule_connection::{PlainRuleConnectionRefusal, plain_rule_disclosure_query};
use orrery_model::{
    AGENT_SPEC_SCHEMA, AgentSpec, HostSpec, LocalHost as LocalSpec, OrreryConfigReview, SecretsConfig, SshHost,
};
use orrery_run::orchestrator::{CancelledBeforeOpen, SessionFactory, SessionOrigin};
use orrery_testkit::{FakeSession, local, local_paused, settle};
use pretty_assertions::assert_eq;
use tokio::time::Instant;

const DESTINATION: &str = "https://judge.invalid/v1/messages";

const EVERY_KIND: [(&str, PlainRuleActionClass); 8] = [
    ("edits", PlainRuleActionClass::Edit),
    ("mcpCalls", PlainRuleActionClass::Mcp),
    ("commands", PlainRuleActionClass::Command),
    ("networkHosts", PlainRuleActionClass::Network),
    ("outsidePaths", PlainRuleActionClass::OutsidePath),
    ("plans", PlainRuleActionClass::Plan),
    ("elicitations", PlainRuleActionClass::Elicitation),
    ("incomingPrompts", PlainRuleActionClass::Prompt),
];

fn judge() -> Json {
    json!({ "provider": { "kind": "anthropic" }, "destination": DESTINATION, "credential": "judge-key" })
}

/// `review:` with these `plainRules`.
fn review(plain_rules: Json) -> OrreryConfigReview {
    from_value(json!({ "plainRules": plain_rules })).unwrap()
}

fn config(plain_rules: Json) -> PlainRuleJudgeConfig {
    PlainRuleJudgeConfig {
        review: Some(review(plain_rules)),
        agents: Vec::new(),
    }
}

/// The judge turned on, and these experimental kinds.
fn with_kinds(kinds: Json) -> Json {
    json!({ "enabled": true, "judge": judge(), "experimental": { "kinds": kinds } })
}

/// `judge-key`, read from this variable and pinned to the judge's destination.
fn secrets_from(variable: &str) -> SecretsConfig {
    from_value(json!({
        "judge-key": { "host": "local", "provider": "env", "name": variable, "destination": DESTINATION },
    }))
    .unwrap()
}

fn grant(judge: &Json, class: PlainRuleActionClass, agents: &[AgentSpec]) -> DisclosureGrantEntry {
    let query = plain_rule_disclosure_query(Some(judge), class, agents).unwrap();
    DisclosureGrantEntry {
        purpose: ReviewJudge::ReviewJudge,
        destination: query.destination,
        provider_version: query.provider_version,
        request_schema: query.request_schema,
    }
}

/// The run `run-1`. Its lookup waits for `gate`.
struct Runs {
    gate: Promise<()>,
    /// Lookups that ran to their end.
    answered: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl ResourceResolver for Runs {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        self.gate.clone().await;
        self.answered.set(self.answered.get() + 1);
        Ok((run_id == "run-1").then(|| RunFacts {
            workflow_id: "w".to_owned(),
            ..RunFacts::default()
        }))
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        true
    }
}

/// A budget that always has a call left.
struct Budget {
    durable: bool,
}

#[async_trait(?Send)]
impl JudgeBudget for Budget {
    async fn reserve(&self, _: &str, _: i64) -> bool {
        true
    }
    fn durable(&self) -> bool {
        self.durable
    }
}

#[async_trait(?Send)]
impl OwnerJudgeBudget for Budget {
    async fn initialize(&self) -> JudgeBudgetInitResult {
        JudgeBudgetInitResult::Initialized {
            day: "2026-11-23".into(),
        }
    }
    async fn replace(&self) -> JudgeBudgetInitResult {
        self.initialize().await
    }
}

fn qualified(durable: bool) -> QualifiedJudgeBudget {
    QualifiedJudgeBudget::Durable {
        budget: Rc::new(Budget { durable }),
        store_dir: "/s".into(),
        anchor_dir: "/a".into(),
    }
}

type BudgetLookup = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<QualifiedJudgeBudget>>>;

/// A lookup that gives this budget, or fails.
fn budget(found: Result<QualifiedJudgeBudget>) -> BudgetLookup {
    Rc::new(move || {
        let found = found.clone();
        Box::pin(async move { found })
    })
}

/// What a source is made with. By default everything a judge needs is in place.
struct Setup {
    config: PlainRuleJudgeConfig,
    agents: Option<Rc<dyn PlainRuleAgentService>>,
    budget: BudgetLookup,
    gate: Promise<()>,
    owned: bool,
    /// The classes the owner granted.
    grants: Vec<PlainRuleActionClass>,
    /// The secrets that credential may use, when not every one.
    secrets: Option<SecretGrant>,
    audit: Option<Rc<dyn AuditSink>>,
    fetch: Option<Rc<dyn Fetch>>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            config: config(json!({ "enabled": true, "judge": judge() })),
            agents: None,
            budget: budget(Ok(qualified(true))),
            gate: Promise::resolved(()),
            owned: true,
            grants: vec![PlainRuleActionClass::Read],
            secrets: None,
            audit: None,
            fetch: None,
        }
    }
}

struct Made {
    source: Rc<dyn PlainRuleJudgeSource>,
    /// Of a run pinned to a generation with the same settings as the active one.
    session: PlainRuleJudgeSession,
    credentials: Rc<CredentialStore>,
    issued: Issued,
    /// Run lookups that ran to their end.
    answered: Rc<Cell<usize>>,
}

impl Setup {
    fn of(plain_rules: Json) -> Self {
        Self {
            config: config(plain_rules),
            ..Self::default()
        }
    }

    async fn make(self) -> Made {
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let ownership = OwnershipStore::in_memory();
        if self.owned {
            ownership.record("run-1", "casey").unwrap();
        }
        // What is granted is the judge as configured, or the usual one where none is.
        let review = self.config.review.clone();
        let configured = review.as_ref().and_then(|review| review.plain_rules.clone()?.judge);
        let configured = configured.unwrap_or_else(judge);
        let grants = self.grants.iter();
        let disclosures: Vec<_> = grants
            .map(|class| grant(&configured, *class, &self.config.agents))
            .collect();
        let issued = credentials
            .issue(IssueOptions {
                principal: "casey".into(),
                preset: Some(PresetName::Owner),
                disclosures: (!disclosures.is_empty()).then_some(disclosures),
                secrets: self.secrets,
                ..IssueOptions::default()
            })
            .await
            .unwrap();
        let answered: Rc<Cell<usize>> = Rc::default();
        let active = self.config;
        let source = plain_rule_judge_source(PlainRuleJudgeSourceOptions {
            config: Rc::new(move || active.clone()),
            agents: self.agents,
            budget: self.budget,
            resolver: Rc::new(Runs {
                gate: self.gate,
                answered: Rc::clone(&answered),
            }),
            ownership,
            credentials: Rc::clone(&credentials),
            audit: self.audit,
            fetch: self.fetch,
        });
        let session = PlainRuleJudgeSession {
            run_id: "run-1".into(),
            agent_id: "a".into(),
            host: LocalSpec::new("local".into()).into(),
            secrets: Some(secrets_from("JUDGE_KEY")),
            pinned: Some(PinnedReview { review }),
        };
        Made {
            source,
            session,
            credentials,
            issued,
            answered,
        }
    }
}

impl Made {
    /// Prepares for the session as `change` leaves it.
    async fn prepare_for(&self, change: impl FnOnce(&mut PlainRuleJudgeSession)) -> PlainRuleJudgeForSession {
        let mut session = self.session.clone();
        change(&mut session);
        self.source.prepare(session, AbortSignal::never()).await.unwrap()
    }

    async fn prepare(&self) -> PlainRuleJudgeForSession {
        self.prepare_for(|_| ()).await
    }

    async fn pinned_to(&self, review: Option<OrreryConfigReview>) -> PlainRuleJudgeForSession {
        self.prepare_for(|session| session.pinned = Some(PinnedReview { review }))
            .await
    }
}

/// `prepared`, or why not.
fn said(prepared: PlainRuleJudgeForSession) -> &'static str {
    prepared.map_or_else(PlainRuleJudgeUnavailable::as_str, |_| "prepared")
}

/// The classes that have a judge, by `JudgeKinds`' names.
fn classes(kinds: &JudgeKinds) -> Vec<&'static str> {
    use PlainRuleActionClass as Class;
    let JudgeKinds {
        edit,
        mcp,
        command,
        network,
        outside_path,
        plan,
        elicitation,
        prompt,
    } = kinds;
    let all = [
        (Class::Edit, edit),
        (Class::Mcp, mcp),
        (Class::Command, command),
        (Class::Network, network),
        (Class::OutsidePath, outside_path),
        (Class::Plan, plan),
        (Class::Elicitation, elicitation),
        (Class::Prompt, prompt),
    ];
    let held = all.iter().filter(|(_, judge)| judge.is_some());
    held.map(|(class, _)| class.as_str()).collect()
}

fn unavailable_kinds(prepared: &PreparedSessionJudge) -> Vec<(&'static str, &'static str)> {
    let kinds = prepared.kinds_unavailable.iter();
    kinds.map(|(kind, reason)| (kind.as_str(), reason.as_str())).collect()
}

#[test]
fn prepares_a_judge_from_the_config_the_owners_grant_and_a_durable_budget() {
    local(async {
        let prepared = Setup::default().make().await.prepare().await;
        assert!(prepared.ok().unwrap().prepared.durable_budget);
    });
}

#[test]
fn gives_no_judge_without_a_config_off_the_local_host_or_without_a_durable_budget() {
    local(async {
        let unconfigured = Setup {
            config: PlainRuleJudgeConfig::default(),
            ..Setup::default()
        };
        assert_eq!(said(unconfigured.make().await.prepare().await), "not-configured");

        let made = Setup::default().make().await;
        let remote: HostSpec = SshHost::new("box".into(), "box.invalid".into()).into();
        let prepared = made.prepare_for(|session| session.host = remote).await;
        assert_eq!(said(prepared), "not-local");

        let none = QualifiedJudgeBudget::Unavailable {
            reason: QualifiedJudgeBudgetReason::Unavailable(JudgeBudgetUnavailableReason::Platform),
        };
        for (found, reason) in [(none, "budget-unavailable"), (qualified(false), "budget-not-durable")] {
            let setup = Setup {
                budget: budget(Ok(found)),
                ..Setup::default()
            };
            assert_eq!(said(setup.make().await.prepare().await), reason);
        }
    });
}

#[test]
fn gives_no_judge_and_reads_nothing_until_the_owner_opts_in_with_enabled_true() {
    local(async {
        let reads: Rc<Cell<usize>> = Rc::default();
        for plain_rules in [
            json!({ "judge": judge() }),
            json!({ "judge": judge(), "enabled": false }),
        ] {
            let (counted, found) = (Rc::clone(&reads), budget(Ok(qualified(true))));
            let setup = Setup {
                budget: Rc::new(move || {
                    counted.set(counted.get() + 1);
                    found()
                }),
                ..Setup::of(plain_rules)
            };
            assert_eq!(said(setup.make().await.prepare().await), "not-enabled");
        }
        assert_eq!(reads.get(), 0);
    });
}

#[test]
fn gives_no_judge_without_the_owners_disclosure_grant_or_a_durable_run_owner() {
    local(async {
        let ungranted = Setup {
            grants: Vec::new(),
            ..Setup::default()
        };
        assert_eq!(said(ungranted.make().await.prepare().await), "disclosure-grant-missing");
        let unowned = Setup {
            owned: false,
            ..Setup::default()
        };
        assert_eq!(said(unowned.make().await.prepare().await), "run-not-authorized");
        let made = Setup::default().make().await;
        let prepared = made.prepare_for(|session| session.run_id = "unknown".into()).await;
        assert_eq!(said(prepared), "run-not-authorized");
    });
}

#[test]
fn never_fails_even_when_a_piece_does() {
    local(async {
        let setup = Setup {
            budget: budget(Err(OrreryError::plain("boom"))),
            ..Setup::default()
        };
        assert_eq!(said(setup.make().await.prepare().await), "run-not-authorized");
    });
}

#[test]
fn is_active_and_every_session_the_factory_opens_is_offered_to_the_judge_source_first() {
    const { assert!(PLAIN_RULE_JUDGE_ACTIVE) };
    local(async {
        let h = Harness::answering(|| Err(PlainRuleJudgeUnavailable::NotConfigured));
        let asked = options();
        h.open(asked.clone(), Some(origin(None))).await.unwrap();
        assert_eq!(h.source.seen.borrow().len(), 1);
        // No judge: the very options asked for, nothing added or replaced.
        h.opened_as_asked(&asked);
        assert_eq!(h.told(), []);
    });
}

#[test]
fn prepares_only_the_experimental_kinds_the_config_turns_on_each_needing_its_own_grant() {
    use PlainRuleActionClass::{Command, Edit, Mcp, Read};
    local(async {
        let granting = |plain_rules, grants: &[_]| Setup {
            grants: grants.to_vec(),
            ..Setup::of(plain_rules)
        };
        let off = granting(
            json!({ "enabled": true, "judge": judge() }),
            &[Read, Edit, Mcp, Command],
        );
        let prepared = off.make().await.prepare().await.ok().unwrap();
        assert_eq!(classes(&prepared.kinds), [""; 0]);
        assert_eq!(unavailable_kinds(&prepared), []);

        let on = || with_kinds(json!({ "edits": true, "mcpCalls": true, "commands": false }));
        let all = granting(on(), &[Read, Edit, Mcp, Command]).make().await;
        let prepared = all.prepare().await.ok().unwrap();
        assert_eq!(classes(&prepared.kinds), ["edit", "mcp"]);

        // A kind turned on without its grant is left out; the read judge still stands.
        let prepared = granting(on(), &[Read, Mcp]).make().await.prepare().await.ok().unwrap();
        assert_eq!(unavailable_kinds(&prepared), [("edits", "disclosure-grant-missing")]);
        assert_eq!(classes(&prepared.kinds), ["mcp"]);
    });
}

/// Every switch turns on its own class and no other, under that class's grant.
#[test]
fn each_kind_is_prepared_under_its_own_class_and_put_in_its_own_place() {
    local(async {
        for (name, class) in EVERY_KIND {
            let on = with_kinds(json!({ name: true }));
            let granted = Setup {
                grants: vec![PlainRuleActionClass::Read, class],
                ..Setup::of(on.clone())
            };
            let prepared = granted.make().await.prepare().await.ok().unwrap();
            assert_eq!(classes(&prepared.kinds), [class.as_str()], "{name}");
            assert_eq!(unavailable_kinds(&prepared), [], "{name}");

            let prepared = Setup::of(on).make().await.prepare().await.ok().unwrap();
            assert_eq!(classes(&prepared.kinds), [""; 0], "{name}");
            assert_eq!(unavailable_kinds(&prepared), [(name, "disclosure-grant-missing")]);
        }
    });
}

#[test]
fn reads_the_runs_pinned_judge_settings_and_none_when_the_active_generation_now_says_otherwise() {
    local(async {
        let made = Setup::default().make().await;
        // A run bound to no generation has nothing pinned to read.
        let unpinned = made.prepare_for(|session| session.pinned = None).await;
        assert_eq!(said(unpinned), "config-not-pinned");
        // Its generation configured no judge.
        assert_eq!(said(made.pinned_to(None).await), "not-configured");
        // The active generation has another judge, or another switch: neither set is used.
        let mut other = judge();
        other["credential"] = "other-key".into();
        let other = json!({ "enabled": true, "judge": other });
        for pinned in [other, with_kinds(json!({ "mcpCalls": true }))] {
            assert_eq!(said(made.pinned_to(Some(review(pinned))).await), "config-changed");
        }
        // Not configured anywhere: nothing to say.
        let unconfigured = Setup {
            config: PlainRuleJudgeConfig::default(),
            ..Setup::default()
        };
        let made = unconfigured.make().await;
        let unpinned = made.prepare_for(|session| session.pinned = None).await;
        assert_eq!(said(unpinned), "not-configured");
    });
}

/// `isDeepStrictEqual`: the order of keys and how a number is written do not count, everything else does.
#[test]
fn compares_the_pinned_and_the_active_settings_by_value() {
    local(async {
        let limited = |limits: &str| {
            let judge = format!(
                r#""judge":{{"provider":{{"kind":"anthropic"}},"destination":"{DESTINATION}","credential":"judge-key","limits":{limits}}}"#
            );
            parse(&format!(r#"{{"enabled":true,{judge}}}"#)).unwrap()
        };
        let made = Setup::of(limited(r#"{"timeoutMs":5000,"maxCallsPerDay":9}"#))
            .make()
            .await;
        for (pinned, answer) in [
            (r#"{"maxCallsPerDay":9.0,"timeoutMs":5e3}"#, "prepared"),
            (r#"{"timeoutMs":5000,"maxCallsPerDay":8}"#, "config-changed"),
            (r#"{"timeoutMs":5000,"maxCallsPerDay":"9"}"#, "config-changed"),
            (r#"{"timeoutMs":5000}"#, "config-changed"),
        ] {
            assert_eq!(
                said(made.pinned_to(Some(review(limited(pinned)))).await),
                answer,
                "{pinned}"
            );
        }

        let made = Setup::default().make().await;
        for experimental in [
            json!({}),
            json!({ "kinds": {} }),
            json!({ "kinds": { "edits": false } }),
        ] {
            let pinned = json!({ "enabled": true, "judge": judge(), "experimental": experimental });
            assert_eq!(said(made.pinned_to(Some(review(pinned))).await), "config-changed");
        }
    });
}

#[test]
fn stops_when_the_run_is_cancelled_or_the_deadline_passes_even_mid_read() {
    local(async {
        let made = Setup::default().make().await;
        let done = AbortController::new();
        done.abort_default();
        let prepared = made.source.prepare(made.session.clone(), done.signal()).await;
        assert_eq!(said(prepared.unwrap()), "cancelled");

        // A budget read that never settles is not waited for past the abort.
        let setup = Setup {
            budget: Rc::new(|| Box::pin(std::future::pending())),
            ..Setup::default()
        };
        let made = setup.make().await;
        let stop = AbortController::new();
        let pending = Promise::start({
            let (source, session, signal) = (Rc::clone(&made.source), made.session.clone(), stop.signal());
            async move { source.prepare(session, signal).await }
        });
        assert!(!pending.is_settled());
        stop.abort_default();
        assert_eq!(said(pending.await.unwrap()), "cancelled");
    });
}

/// Everything is wrong at first, and each step puts one piece right: what is said is always the first check
/// that fails, in the order of the TypeScript.
#[test]
fn says_the_first_thing_that_is_missing() {
    #[derive(Clone)]
    struct Pieces {
        cancelled: bool,
        pinned: Option<Option<OrreryConfigReview>>,
        active: Json,
        host: HostSpec,
        budget: QualifiedJudgeBudget,
        owned: bool,
        grants: Vec<PlainRuleActionClass>,
    }
    async fn answer(pieces: &Pieces) -> &'static str {
        let Pieces { owned, grants, .. } = pieces.clone();
        let setup = Setup {
            budget: budget(Ok(pieces.budget.clone())),
            owned,
            grants,
            ..Setup::of(pieces.active.clone())
        };
        let made = setup.make().await;
        let session = PlainRuleJudgeSession {
            host: pieces.host.clone(),
            pinned: pieces.pinned.clone().map(|review| PinnedReview { review }),
            ..made.session
        };
        let stop = AbortController::new();
        if pieces.cancelled {
            stop.abort_default();
        }
        said(made.source.prepare(session, stop.signal()).await.unwrap())
    }
    local(async {
        let enabled = json!({ "enabled": true, "judge": judge() });
        let mut pieces = Pieces {
            cancelled: true,
            pinned: None,
            active: with_kinds(json!({ "edits": true })),
            host: SshHost::new("box".into(), "box.invalid".into()).into(),
            budget: QualifiedJudgeBudget::Unavailable {
                reason: QualifiedJudgeBudgetReason::NotReady,
            },
            owned: false,
            grants: Vec::new(),
        };
        assert_eq!(answer(&pieces).await, "cancelled");
        pieces.cancelled = false;
        assert_eq!(answer(&pieces).await, "config-not-pinned");
        pieces.pinned = Some(None);
        assert_eq!(answer(&pieces).await, "not-configured");
        pieces.pinned = Some(Some(review(json!({ "judge": judge() }))));
        assert_eq!(answer(&pieces).await, "not-enabled");
        pieces.pinned = Some(Some(review(enabled.clone())));
        assert_eq!(answer(&pieces).await, "config-changed");
        pieces.active = enabled;
        assert_eq!(answer(&pieces).await, "not-local");
        pieces.host = LocalSpec::new("local".into()).into();
        assert_eq!(answer(&pieces).await, "budget-unavailable");
        pieces.budget = qualified(false);
        assert_eq!(answer(&pieces).await, "run-not-authorized");
        pieces.owned = true;
        assert_eq!(answer(&pieces).await, "disclosure-grant-missing");
        pieces.grants.push(PlainRuleActionClass::Read);
        assert_eq!(answer(&pieces).await, "budget-not-durable");
        pieces.budget = qualified(true);
        assert_eq!(answer(&pieces).await, "prepared");
    });
}

/// Cancels the run as a judge on it is prepared, the last thing preparation does.
struct Cancels(AbortController);

#[async_trait(?Send)]
impl PlainRuleAgentService for Cancels {
    fn warm(&self, _: &Rc<PlainRuleAgentSetup>) {
        self.0.abort_default();
    }

    async fn ask(&self, _: &Rc<PlainRuleAgentSetup>, _: &str, _: &AbortSignal, _: BeforeAsk) -> Result<String> {
        unreachable!("nothing is asked")
    }
}

#[test]
fn a_judge_prepared_as_the_run_is_cancelled_is_not_given() {
    local(async {
        let run = AbortController::new();
        let on_agent = json!({ "provider": { "kind": "acp", "agent": "other", "billing": "unverified" } });
        let mut configured = config(json!({ "enabled": true, "judge": on_agent }));
        let agent = json!({ "id": "other", "command": "agent" });
        configured.agents.push(AGENT_SPEC_SCHEMA.read(&agent).unwrap());
        let setup = Setup {
            config: configured,
            agents: Some(Rc::new(Cancels(run.clone()))),
            ..Setup::default()
        };
        let made = setup.make().await;
        let prepared = made.source.prepare(made.session.clone(), run.signal()).await;
        assert_eq!(said(prepared.unwrap()), "cancelled");
    });
}

/// What the TypeScript leaves "to settle alone" goes on here too: nothing is cut off half way.
#[test]
fn a_lookup_nobody_waits_for_any_more_still_runs_to_its_end() {
    local(async {
        let (gate, open) = Promise::with_resolver();
        let read: Rc<Cell<bool>> = Rc::default();
        let budget_read = Setup {
            budget: {
                let (gate, read) = (gate.clone(), Rc::clone(&read));
                Rc::new(move || {
                    let (gate, read) = (gate.clone(), Rc::clone(&read));
                    Box::pin(async move {
                        gate.await;
                        read.set(true);
                        Ok(qualified(true))
                    })
                })
            },
            ..Setup::default()
        };
        // The disclosure is bound to the run's owner, which looks the run up.
        let binding = Setup {
            gate,
            ..Setup::default()
        };
        let (budget_read, binding) = (budget_read.make().await, binding.make().await);
        for made in [&budget_read, &binding] {
            let stop = AbortController::new();
            let mut pending = made.source.prepare(made.session.clone(), stop.signal());
            assert!(futures_util::poll!(pending.as_mut()).is_pending());
            stop.abort_default();
            assert_eq!(said(pending.await.unwrap()), "cancelled");
        }
        settle().await;
        assert_eq!((read.get(), binding.answered.get()), (false, 0));
        open.resolve(());
        settle().await;
        assert_eq!((read.get(), binding.answered.get()), (true, 1));
    });
}

/// The reply that covers every rule of `frame`.
fn covering(frame: &str) -> String {
    let frame = parse(frame).unwrap();
    let verdicts: Vec<Json> = frame["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rule| {
            json!({
                "ruleId": rule["id"],
                "ruleRevision": rule["revision"],
                "verdict": "covered",
                "reasonCode": "matches-criterion",
            })
        })
        .collect();
    stringify(&json!({
        "schema": "orca-plain-rule-verdict/v1", // rename-keep: judge wire format
        "requestId": frame["requestId"],
        "verdicts": verdicts,
    }))
}

/// Asks about reading `a.md`, under one rule. Its outcome and verdict, and the rule that decided.
async fn ask(judge: &JudgePermission) -> (PlainRuleOutcome, PlainRuleVerdict, Option<String>) {
    let input = PlainRuleJudgeInput {
        rules: vec![PlainRuleCandidate {
            rule_id: "config:0".into(),
            rule_revision: "r1".into(),
            criterion: "Reading docs.".into(),
        }],
        restrictions: PlainRuleRestrictions {
            deny: false,
            ask: false,
        },
        action: PlainRuleAction {
            kind: "read".into(),
            title: "Read a.md".into(),
            locations: vec!["a.md".into()],
            in_workspace: true,
            targets_verified: true,
            ..PlainRuleAction::default()
        },
    };
    let said = judge(input, AbortSignal::never()).await.unwrap();
    (said.outcome, said.verdict, said.rule_id)
}

const REFUSED: (PlainRuleOutcome, PlainRuleVerdict, Option<String>) =
    (PlainRuleOutcome::NoMatch, PlainRuleVerdict::Unavailable, None);

/// A provider that covers every rule. `sent` gets each request.
fn provider(sent: &Rc<RefCell<Vec<Request>>>) -> Rc<dyn Fetch> {
    let sent = Rc::clone(sent);
    Rc::new(async move |request: Request| {
        let body = parse(std::str::from_utf8(request.body.as_ref().unwrap()).unwrap()).unwrap();
        let frame = body["messages"].as_array().unwrap().last().unwrap()["content"].as_str();
        let answer = json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "text", "text": covering(frame.unwrap()) }],
            "stop_reason": "end_turn",
        });
        sent.borrow_mut().push(request);
        Ok(Response::json_of(200, &answer))
    })
}

/// The read judge, with its key in a variable that is set. Cargo sets this one for every test, so a test
/// need not change the environment.
async fn hosted_judge(made: &Made) -> JudgePermission {
    let secrets = secrets_from("CARGO_PKG_NAME");
    let prepared = made.prepare_for(|session| session.secrets = Some(secrets)).await;
    prepared.ok().unwrap().prepared.judge
}

/// The key is leased under the run owner's own credentials: once they are revoked, nothing is sent.
#[test]
fn a_prepared_hosted_judge_asks_its_provider_with_the_owners_key_until_the_grant_is_revoked() {
    local(async {
        let sent: Rc<RefCell<Vec<Request>>> = Rc::default();
        let setup = Setup {
            fetch: Some(provider(&sent)),
            ..Setup::default()
        };
        let made = setup.make().await;
        let judge = hosted_judge(&made).await;
        assert_eq!(sent.borrow().len(), 0);

        let allowed = (
            PlainRuleOutcome::Allow,
            PlainRuleVerdict::Covered,
            Some("config:0".to_owned()),
        );
        assert_eq!(ask(&judge).await, allowed);
        {
            let sent = sent.borrow();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].url.as_str(), DESTINATION);
            assert_eq!(
                sent[0].headers.get("x-api-key").as_deref(),
                Some(env!("CARGO_PKG_NAME"))
            );
        }
        made.credentials.revoke(&made.issued.credential.id).await.unwrap();
        assert_eq!(ask(&judge).await, REFUSED);
        assert_eq!(sent.borrow().len(), 1);
    });
}

/// Revokes a credential as soon as a use of a secret was allowed, before the key is handed over.
#[derive(Default)]
struct RevokesOnceAllowed {
    credential: RefCell<Option<(Rc<CredentialStore>, String)>>,
    events: RefCell<Vec<(AuditEvent, AuditOutcome)>>,
}

impl AuditSink for RevokesOnceAllowed {
    fn record(&self, entry: AuditRecord) {
        self.events.borrow_mut().push((entry.event, entry.outcome));
        if entry.event != AuditEvent::SecretUse {
            return;
        }
        if let Some((credentials, id)) = self.credential.take() {
            let revoked = Promise::start(async move { credentials.revoke(&id).await });
            assert!(revoked.peek().unwrap().unwrap());
        }
    }
}

/// The use decision is made again, synchronously, as the key is handed over. The disclosure grant is on
/// another credential, which stays.
#[test]
fn a_key_whose_grant_is_revoked_after_its_use_was_allowed_is_not_sent() {
    local(async {
        let sent: Rc<RefCell<Vec<Request>>> = Rc::default();
        let audit: Rc<RevokesOnceAllowed> = Rc::default();
        let setup = Setup {
            secrets: Some(Grant::Only(Vec::new())),
            audit: Some(Rc::clone(&audit) as _),
            fetch: Some(provider(&sent)),
            ..Setup::default()
        };
        let made = setup.make().await;
        let owner = IssueOptions {
            principal: "casey".into(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        let for_secrets = made.credentials.issue(owner).await.unwrap().credential.id;
        let judge = hosted_judge(&made).await;
        audit
            .credential
            .replace(Some((Rc::clone(&made.credentials), for_secrets)));
        assert_eq!(ask(&judge).await, REFUSED);
        assert_eq!(sent.borrow().len(), 0);
        assert_eq!(
            *audit.events.borrow(),
            [
                (AuditEvent::JudgeDisclosure, AuditOutcome::Succeeded),
                (AuditEvent::SecretUse, AuditOutcome::Succeeded),
            ]
        );
    });
}

/// An agent that answers every rule as covered, with tools of its own and an account it cannot name, as
/// over ACP. `log` gets each question.
struct StandIn {
    log: Rc<RefCell<Vec<String>>>,
}

#[async_trait(?Send)]
impl AgentAsker for StandIn {
    async fn ask(
        &self,
        text: &str,
        _signal: &AbortSignal,
        before_send: BeforeAsk,
    ) -> std::result::Result<AgentAnswer, AgentAskFailed> {
        let session = AskedSession {
            own_tools_none: false,
            account: AgentAskAccount::Unknown,
        };
        before_send(&session).map_err(|error| ask_failure("other", error, AskStep::Answer))?;
        self.log.borrow_mut().push(text.to_owned());
        Ok(AgentAnswer {
            text: covering(text.lines().last().unwrap()),
            own_tools_none: false,
            warm: true,
            model: None,
            usage: None,
        })
    }

    async fn close(&self) {}
}

/// "a judge on an ACP agent, end to end" of judge-agents-701.test.ts, but for the ACP agent's process and
/// its connection: the agent is a stand-in behind `JudgeAgents`.
#[test]
fn a_judge_on_a_stand_in_agent_is_prepared_under_the_owners_grant_asks_the_agent_and_only_advises() {
    local(async {
        let agent = json!({ "id": "other", "command": "agent", "args": ["--ask"], "env": { "ASK_LOG": "log" } });
        let agent: AgentSpec = AGENT_SPEC_SCHEMA.read(&agent).unwrap();
        let log: Rc<RefCell<Vec<String>>> = Rc::default();
        let started: Rc<RefCell<Vec<AgentSpec>>> = Rc::default();
        let agents = JudgeAgents::new(JudgeAgentsOptions::new({
            let (log, started) = (Rc::clone(&log), Rc::clone(&started));
            Rc::new(move |asked| {
                started.borrow_mut().push(asked.agent);
                let asker = StandIn { log: Rc::clone(&log) };
                Box::pin(async move { Ok(Rc::new(asker) as Rc<dyn AgentAsker>) })
            })
        }));
        let on_agent = json!({
            "provider": { "kind": "acp", "agent": "other", "billing": "unverified" },
            "limits": { "timeoutMs": 20_000 },
        });
        let mut configured = config(json!({ "enabled": true, "judge": on_agent }));
        configured.agents.push(agent.clone());
        let setup = |grants| Setup {
            config: configured.clone(),
            agents: Some(Rc::new(agents.clone())),
            grants,
            ..Setup::default()
        };

        // Without the owner's grant no judge is prepared, and no agent started.
        let ungranted = setup(Vec::new()).make().await;
        assert_eq!(said(ungranted.prepare().await), "disclosure-grant-missing");
        assert_eq!(started.borrow().len(), 0);

        let made = setup(vec![PlainRuleActionClass::Read]).make().await;
        let prepared = made.prepare_for(|session| session.secrets = None).await;
        let prepared = prepared.ok().unwrap().prepared;
        let advised = (
            PlainRuleOutcome::Advise,
            PlainRuleVerdict::Covered,
            Some("config:0".to_owned()),
        );
        assert_eq!(ask(&prepared.judge).await, advised);
        assert_eq!(log.borrow().len(), 1);
        // Revoked: the agent is still running, and is asked nothing.
        assert!(made.credentials.revoke(&made.issued.credential.id).await.unwrap());
        assert_eq!(ask(&prepared.judge).await, REFUSED);
        assert_eq!(log.borrow().len(), 1);
        let started = started.take();
        let starts: Vec<_> = started
            .iter()
            .map(|it| (&it.id, &it.command, &it.args, &it.env))
            .collect();
        assert_eq!(starts, [(&agent.id, &agent.command, &agent.args, &agent.env)]);
        agents.close().await;
    });
}

// ------------------------------------------------------------ the judged session factory

/// Opens every session it is asked for, and keeps what it was asked with.
#[derive(Default)]
struct Sessions {
    opened: RefCell<Vec<(OpenSessionOptions, Option<SessionOrigin>)>>,
}

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.opened.borrow_mut().push((options, origin));
        Ok(Rc::new(FakeSession::new("s", "a")))
    }
}

type Prepare = dyn Fn(AbortSignal) -> LocalBoxFuture<'static, Result<PlainRuleJudgeForSession>>;

struct Source {
    prepare: Box<Prepare>,
    seen: RefCell<Vec<(PlainRuleJudgeSession, AbortSignal)>>,
}

#[async_trait(?Send)]
impl PlainRuleJudgeSource for Source {
    async fn prepare(&self, session: PlainRuleJudgeSession, signal: AbortSignal) -> Result<PlainRuleJudgeForSession> {
        self.seen.borrow_mut().push((session, signal.clone()));
        (self.prepare)(signal).await
    }
}

struct Harness {
    factory: Rc<dyn SessionFactory>,
    sessions: Rc<Sessions>,
    source: Rc<Source>,
    unavailable: Rc<RefCell<Vec<PlainRuleJudgeUnavailableInfo>>>,
}

impl Harness {
    fn new(
        prepare: impl Fn(AbortSignal) -> LocalBoxFuture<'static, Result<PlainRuleJudgeForSession>> + 'static,
    ) -> Self {
        let sessions: Rc<Sessions> = Rc::default();
        let source = Rc::new(Source {
            prepare: Box::new(prepare),
            seen: RefCell::default(),
        });
        let unavailable: Rc<RefCell<Vec<_>>> = Rc::default();
        let told = Rc::clone(&unavailable);
        let factory = with_plain_rule_judge(
            Rc::clone(&sessions) as _,
            Rc::clone(&source) as _,
            Some(Rc::new(move |info| told.borrow_mut().push(info))),
        );
        Self {
            factory,
            sessions,
            source,
            unavailable,
        }
    }

    fn answering(answer: impl Fn() -> PlainRuleJudgeForSession + 'static) -> Self {
        Self::new(move |_| {
            let answer = answer();
            Box::pin(async move { Ok(answer) })
        })
    }

    /// One that prepares this judge.
    fn preparing(prepared: &PreparedSessionJudge) -> Self {
        let prepared = prepared.clone();
        Self::answering(move || Ok(prepared.clone()))
    }

    /// Asks for the session now, up to the first wait.
    fn open(
        &self,
        options: OpenSessionOptions,
        origin: Option<SessionOrigin>,
    ) -> Promise<Result<Rc<dyn AgentSession>>> {
        let factory = Rc::clone(&self.factory);
        Promise::start(async move { factory.open(options, origin).await })
    }

    fn told(&self) -> Vec<PlainRuleJudgeUnavailableInfo> {
        self.unavailable.borrow().clone()
    }

    fn opened(&self) -> usize {
        self.sessions.opened.borrow().len()
    }

    /// One session was opened, with what was asked for and no judge.
    #[track_caller]
    fn opened_as_asked(&self, asked: &OpenSessionOptions) {
        let opened = self.sessions.opened.borrow();
        let [(options, origin)] = &opened[..] else {
            panic!("{} sessions were opened", opened.len());
        };
        assert!(options.judge_permission.is_none() && options.judge_kinds.is_none());
        assert_asked(options, asked);
        assert_eq!(origin.as_ref().unwrap().run_id, "run-1");
    }
}

/// `opened` has what `asked` set.
#[track_caller]
fn assert_asked(opened: &OpenSessionOptions, asked: &OpenSessionOptions) {
    assert!(Rc::ptr_eq(&opened.host, &asked.host));
    assert!(Rc::ptr_eq(
        opened.ask_permission.as_ref().unwrap(),
        asked.ask_permission.as_ref().unwrap()
    ));
    assert_eq!(opened.agent, asked.agent);
    assert_eq!(opened.secrets, asked.secrets);
    assert_eq!(opened.cwd, asked.cwd);
    assert_eq!(opened.permission_files, asked.permission_files);
}

fn options() -> OpenSessionOptions {
    let agent = json!({ "id": "a", "command": "agent", "permissions": { "default": "ask", "rules": [] } });
    let host: Rc<dyn AgentHost> = Rc::new(LocalHost::new(LocalSpec::new("local".into())));
    OpenSessionOptions {
        secrets: Some(secrets_from("JUDGE_KEY")),
        permission_files: Some(vec!["orrery.permissions.json".into()]),
        ask_permission: Some(Rc::new(|_, _, _| Box::pin(async { Ok(None) }))),
        ..OpenSessionOptions::new(host, AGENT_SPEC_SCHEMA.read(&agent).unwrap(), "/work")
    }
}

/// `run-1`, bound to no generation.
fn origin(signal: Option<AbortSignal>) -> SessionOrigin {
    SessionOrigin {
        run_id: "run-1".into(),
        generation_id: None,
        remotes: None,
        pool: None,
        check_pick: None,
        review: None,
        incoming: None,
        signal,
    }
}

/// `run-1`, bound to the generation `g`.
fn bound(signal: Option<AbortSignal>) -> Option<SessionOrigin> {
    Some(SessionOrigin {
        generation_id: Some("g".into()),
        ..origin(signal)
    })
}

/// A judge that is ready.
async fn a_judge() -> PreparedSessionJudge {
    Setup::default().make().await.prepare().await.ok().unwrap()
}

fn told(reason: PlainRuleJudgeUnavailable, kind: Option<KindSwitch>) -> PlainRuleJudgeUnavailableInfo {
    PlainRuleJudgeUnavailableInfo {
        run_id: "run-1".into(),
        agent_id: "a".into(),
        reason,
        kind,
    }
}

const CANCELLED: PlainRuleJudgeUnavailable = PlainRuleJudgeUnavailable::Refused(PlainRuleConnectionRefusal::Cancelled);

#[track_caller]
fn assert_cancelled(opened: Result<Rc<dyn AgentSession>>) {
    let error = opened.err().expect("a refusal");
    assert!(error.is(ErrorCode::Cancelled));
    assert_eq!(
        error.message(),
        "the run was cancelled while its session was being prepared"
    );
    // The agent was never started, so its health is not marked down.
    assert_eq!(error.attached(), Some(&CancelledBeforeOpen));
}

/// Whether the wait that began at `started` ended at the deadline.
#[track_caller]
fn assert_waited_to_the_deadline(started: Instant) {
    let deadline = Duration::from_millis(PLAIN_RULE_JUDGE_PREPARE_MS);
    let waited = started.elapsed();
    assert!(
        waited >= deadline && waited < deadline + Duration::from_millis(10),
        "{waited:?}"
    );
}

#[test]
fn hands_the_prepared_judge_to_the_session_from_the_runs_pinned_settings() {
    local(async {
        let prepared = a_judge().await;
        let h = Harness::preparing(&prepared);
        let pinned = review(json!({ "judge": judge() }));
        let from = SessionOrigin {
            review: Some(pinned.clone()),
            ..bound(None).unwrap()
        };
        let asked = options();
        h.open(asked.clone(), Some(from)).await.unwrap();
        {
            let seen = h.source.seen.borrow();
            let session = &seen[0].0;
            assert_eq!((&*session.run_id, &*session.agent_id), ("run-1", "a"));
            assert_eq!(session.pinned.as_ref().unwrap().review, Some(pinned));
            assert_eq!(&session.host, asked.host.spec());
            assert_eq!(session.secrets, asked.secrets);
            let opened = h.sessions.opened.borrow();
            let options = &opened[0].0;
            assert!(Rc::ptr_eq(
                options.judge_permission.as_ref().unwrap(),
                &prepared.prepared.judge
            ));
            assert_eq!(classes(options.judge_kinds.as_ref().unwrap()), [""; 0]);
            assert_asked(options, &asked);
        }
        assert_eq!(h.told(), []);
        // No generation: nothing pinned.
        h.open(options(), Some(origin(None))).await.unwrap();
        assert!(h.source.seen.borrow()[1].0.pinned.is_none());
        // No run: nobody to prepare one for.
        h.open(options(), None).await.unwrap();
        assert_eq!((h.source.seen.borrow().len(), h.opened()), (2, 3));
        assert!(h.sessions.opened.borrow()[2].0.judge_permission.is_none());
    });
}

#[test]
fn hands_over_the_kinds_that_were_prepared_and_says_which_were_not() {
    local(async {
        let setup = Setup {
            grants: vec![PlainRuleActionClass::Read, PlainRuleActionClass::Mcp],
            ..Setup::of(with_kinds(json!({ "edits": true, "mcpCalls": true })))
        };
        let h = Harness::preparing(&setup.make().await.prepare().await.ok().unwrap());
        h.open(options(), bound(None)).await.unwrap();
        assert_eq!(
            classes(h.sessions.opened.borrow()[0].0.judge_kinds.as_ref().unwrap()),
            ["mcp"]
        );
        let missing = PlainRuleConnectionRefusal::DisclosureGrantMissing;
        assert_eq!(h.told(), [told(missing.into(), Some(KindSwitch::Edits))]);
    });
}

#[test]
fn falls_back_to_exactly_the_session_asked_for_so_every_typed_rule_and_the_human_ask_stand() {
    local(async {
        let h = Harness::answering(|| Err(PlainRuleJudgeUnavailable::ConfigChanged));
        let asked = options();
        h.open(asked.clone(), bound(None)).await.unwrap();
        h.opened_as_asked(&asked);
        assert_eq!(h.told(), [told(PlainRuleJudgeUnavailable::ConfigChanged, None)]);
    });
}

#[test]
fn never_replaces_a_judge_the_session_already_carries() {
    local(async {
        let h = Harness::preparing(&a_judge().await);
        let own = a_judge().await.prepared.judge;
        let asked = OpenSessionOptions {
            judge_permission: Some(Rc::clone(&own)),
            ..options()
        };
        h.open(asked, bound(None)).await.unwrap();
        let kinds = OpenSessionOptions {
            judge_kinds: Some(JudgeKinds::default()),
            ..options()
        };
        h.open(kinds, bound(None)).await.unwrap();
        assert_eq!(h.source.seen.borrow().len(), 0);
        let opened = h.sessions.opened.borrow();
        assert!(Rc::ptr_eq(opened[0].0.judge_permission.as_ref().unwrap(), &own));
        assert!(opened[0].0.judge_kinds.is_none());
        assert!(opened[1].0.judge_permission.is_none() && opened[1].0.judge_kinds.is_some());
    });
}

#[test]
fn opens_without_a_judge_when_preparation_runs_past_the_deadline() {
    local_paused(async {
        let h = Harness::new(|signal| {
            Box::pin(async move {
                signal.wait().await;
                Ok(Err(CANCELLED))
            })
        });
        let (asked, started) = (options(), Instant::now());
        h.open(asked.clone(), bound(Some(AbortSignal::never()))).await.unwrap();
        assert_waited_to_the_deadline(started);
        h.opened_as_asked(&asked);
        assert_eq!(h.told(), [told(PlainRuleJudgeUnavailable::PrepareDeadline, None)]);
    });
}

#[test]
fn opens_nothing_when_the_run_is_cancelled_while_the_judge_is_prepared() {
    local(async {
        let run = AbortController::new();
        let h = Harness::new({
            let run = run.clone();
            move |signal| {
                run.abort("stop");
                Box::pin(async move {
                    signal.wait().await;
                    Ok(Err(CANCELLED))
                })
            }
        });
        assert_cancelled(h.open(options(), bound(Some(run.signal()))).await);
        assert!(h.source.seen.borrow()[0].1.aborted());
        assert_eq!((h.opened(), h.told()), (0, vec![]));
        // Even a judge that was ready by then is not handed to a cancelled run.
        let (late, prepared) = (AbortController::new(), a_judge().await);
        let g = Harness::answering({
            let late = late.clone();
            move || {
                late.abort_default();
                Ok(prepared.clone())
            }
        });
        assert_cancelled(g.open(options(), bound(Some(late.signal()))).await);
        assert_eq!((g.opened(), g.told()), (0, vec![]));
    });
}

#[test]
fn checks_the_runs_cancellation_before_passing_a_session_that_already_has_a_judge_through() {
    local(async {
        let run = AbortSignal::aborted_with("stop");
        let h = Harness::preparing(&a_judge().await);
        let carrying = OpenSessionOptions {
            judge_permission: Some(a_judge().await.prepared.judge),
            ..options()
        };
        assert_cancelled(h.open(carrying, bound(Some(run.clone()))).await);
        assert_cancelled(h.open(options(), bound(Some(run))).await);
        assert_eq!((h.source.seen.borrow().len(), h.opened()), (0, 0));
    });
}

#[test]
fn bounds_its_own_wait_for_a_source_that_ignores_the_signal() {
    local_paused(async {
        // Never settles, and never looks at the signal.
        let h = Harness::new(|_| Box::pin(std::future::pending()));
        let (asked, started) = (options(), Instant::now());
        h.open(asked.clone(), bound(Some(AbortSignal::never()))).await.unwrap();
        assert_waited_to_the_deadline(started);
        h.opened_as_asked(&asked);
        assert_eq!(h.told(), [told(PlainRuleJudgeUnavailable::PrepareDeadline, None)]);

        // Stalled, then the run is cancelled: the factory stops at once and opens nothing.
        let run = AbortController::new();
        let h = Harness::new(|_| Box::pin(std::future::pending()));
        let started = Instant::now();
        let pending = h.open(options(), bound(Some(run.signal())));
        run.abort("stop");
        assert_cancelled(pending.await);
        assert_eq!((started.elapsed(), h.opened()), (Duration::ZERO, 0));

        // A source that fails gives no judge.
        let h = Harness::new(|_| Box::pin(async { Err(OrreryError::plain("boom")) }));
        let asked = options();
        h.open(asked.clone(), bound(None)).await.unwrap();
        h.opened_as_asked(&asked);
        assert_eq!(h.told(), [told(PlainRuleJudgeUnavailable::RunNotAuthorized, None)]);
    });
}

/// It answers `prepared` well after the deadline, ignoring the signal. The preparation itself is not cut
/// off: it runs to its end, and its judge is dropped.
#[test]
fn does_not_use_a_judge_that_turns_up_after_the_deadline() {
    local_paused(async {
        let (late, ready): (Promise<PreparedSessionJudge>, Resolver<_>) = Promise::with_resolver();
        let finished: Rc<Cell<bool>> = Rc::default();
        let h = Harness::new({
            let finished = Rc::clone(&finished);
            move |_| {
                let (late, finished) = (late.clone(), Rc::clone(&finished));
                Box::pin(async move {
                    let prepared = late.await;
                    finished.set(true);
                    Ok(Ok(prepared))
                })
            }
        });
        let asked = options();
        h.open(asked.clone(), bound(Some(AbortSignal::never()))).await.unwrap();
        assert!(!finished.get());
        ready.resolve(a_judge().await);
        settle().await;
        assert!(finished.get());
        h.opened_as_asked(&asked);
        assert_eq!(h.told(), [told(PlainRuleJudgeUnavailable::PrepareDeadline, None)]);
    });
}
