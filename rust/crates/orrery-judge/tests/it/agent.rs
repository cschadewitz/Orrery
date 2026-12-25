//! A judge on one of the person's own agents: from packages/agents/test/plain-rule-agent-701.test.ts.
//! The agent is a fake here. Which configurations name one is in `vectors`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::ask_agent::{AgentAskAccount, AskedSession};
use orrery_base::{AbortSignal, Result, json};
use orrery_contracts::agents::{
    PlainRuleAction, PlainRuleJudgeInput, PlainRuleNetwork, PlainRuleOutcome, PlainRuleVerdict, ProtectedPaths,
};
use orrery_core::features::only_features;
use orrery_guards::judged_lane::{JudgedLane as _, JudgedLaneOptions, JudgedNetworkCall, JudgedNetworkLane};
use orrery_guards::permissions::PermissionEvalContext;
use orrery_guards::policy_call::PolicyCall;
use orrery_judge::connection::{
    ConsumeCredential, JudgeCredentialBinding, JudgeCredentialService, JudgeCredentialUse, OpaqueCredentialRef,
};
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_agent::{BeforeAsk, PlainRuleAgentService, PlainRuleAgentSetup, PlainRuleAgents};
use orrery_judge::plain_rule_connection::{
    PlainRuleConnectionRefusal, PlainRuleJudgeServices, PreparedPlainRuleJudge, prepare_plain_rule_judge,
};
use orrery_model::permission::{self, JudgedKind, JudgedPolicyRule, PermissionBasis, PermissionExplanation};
use orrery_model::permission_types::{JudgedNetwork, PermissionDecision, PermissionRuleMatch, ToolKind};
use orrery_model::{AgentDriver, AgentSpec, PermissionPolicy};
use orrery_testkit::{TempWorkspace, local};
use serde_json::Value;

use crate::support::{Calls, FAR, Grants, answer, boom, grant_state, read_input, signal};

fn agent(id: &str, driver: Option<AgentDriver>) -> AgentSpec {
    let permissions = PermissionPolicy {
        default: None,
        rules: Vec::new(),
    };
    AgentSpec {
        driver,
        ..AgentSpec::new(id.into(), permissions)
    }
}

fn agents() -> Vec<AgentSpec> {
    vec![
        agent("claude", Some(AgentDriver::ClaudeAgentSdk)),
        agent("codex", Some(AgentDriver::CodexAppServer)),
        agent("other", None),
    ]
}

fn on_claude() -> Value {
    json!({ "provider": { "kind": "claude-agent-sdk", "agent": "claude", "model": "claude-haiku-5-5" } })
}
fn on_codex() -> Value {
    json!({ "provider": { "kind": "codex-app-server", "agent": "codex", "model": "gpt-6-luna" } })
}
fn on_acp() -> Value {
    json!({ "provider": { "kind": "acp", "agent": "other", "billing": "unverified" } })
}

/// No key is looked up or leased.
struct NoKeys;

#[async_trait(?Send)]
impl JudgeCredentialService for NoKeys {
    async fn describe(
        &self,
        _reference: &OpaqueCredentialRef,
        _signal: &AbortSignal,
    ) -> Result<Option<JudgeCredentialBinding>> {
        unreachable!("no key is looked up")
    }

    async fn with_credential(
        &self,
        _reference: &OpaqueCredentialRef,
        _usage: &JudgeCredentialUse,
        _signal: &AbortSignal,
        _consume: ConsumeCredential,
        _before_handoff: Option<orrery_base::LocalBoxFuture<'static, Result<()>>>,
    ) -> Result<String> {
        unreachable!("no key is leased")
    }
}

/// The agent a question goes to.
struct Fake {
    session: AskedSession,
    /// Runs while the agent is starting, between the awaited check and the send.
    while_starting: Box<dyn Fn()>,
    answer: fn(&str) -> String,
    sent: RefCell<Vec<String>>,
    warmed: RefCell<Vec<Rc<PlainRuleAgentSetup>>>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            session: AskedSession {
                own_tools_none: true,
                account: AgentAskAccount::Plan,
            },
            while_starting: Box::new(|| ()),
            answer: |frame| answer(frame, "covered"),
            sent: RefCell::default(),
            warmed: RefCell::default(),
        }
    }
}

#[async_trait(?Send)]
impl PlainRuleAgentService for Fake {
    fn warm(&self, setup: &Rc<PlainRuleAgentSetup>) {
        self.warmed.borrow_mut().push(Rc::clone(setup));
    }

    async fn ask(
        &self,
        _setup: &Rc<PlainRuleAgentSetup>,
        text: &str,
        _signal: &AbortSignal,
        before_send: BeforeAsk,
    ) -> Result<String> {
        (self.while_starting)();
        before_send(&self.session)?;
        self.sent.borrow_mut().push(text.to_owned());
        Ok((self.answer)(text))
    }
}

struct With {
    fake: Rc<Fake>,
    grants: Rc<Grants>,
    budget: Rc<Calls>,
    class: PlainRuleActionClass,
}

impl Default for With {
    fn default() -> Self {
        Self {
            fake: Rc::default(),
            grants: Rc::default(),
            budget: Rc::default(),
            class: PlainRuleActionClass::Read,
        }
    }
}

impl With {
    fn session(own_tools_none: bool, account: AgentAskAccount) -> Self {
        Self {
            fake: Rc::new(Fake {
                session: AskedSession {
                    own_tools_none,
                    account,
                },
                ..Fake::default()
            }),
            ..Self::default()
        }
    }

    async fn prepare(&self, config: &Value) -> std::result::Result<PreparedPlainRuleJudge, PlainRuleConnectionRefusal> {
        let services = PlainRuleJudgeServices {
            credentials: Rc::new(NoKeys),
            disclosure: Rc::clone(&self.grants) as _,
            budget: Rc::clone(&self.budget) as _,
            agents: Some(PlainRuleAgents {
                specs: agents(),
                service: Rc::clone(&self.fake) as _,
            }),
            fetch: None,
            now: None,
        };
        prepare_plain_rule_judge(Some(config), services, &signal(), self.class).await
    }

    /// Prepares the judge and asks it once.
    async fn asked(&self, config: &Value, input: PlainRuleJudgeInput) -> (PlainRuleOutcome, PlainRuleVerdict) {
        let made = self.prepare(config).await.unwrap();
        let out = (made.judge)(input, signal()).await.unwrap();
        (out.outcome, out.verdict)
    }
}

const ALLOWED: (PlainRuleOutcome, PlainRuleVerdict) = (PlainRuleOutcome::Allow, PlainRuleVerdict::Covered);
const ADVISED: (PlainRuleOutcome, PlainRuleVerdict) = (PlainRuleOutcome::Advise, PlainRuleVerdict::Covered);
const UNAVAILABLE: (PlainRuleOutcome, PlainRuleVerdict) = (PlainRuleOutcome::NoMatch, PlainRuleVerdict::Unavailable);
const ROUTES: [&str; 2] = ["claude-agent-sdk", "codex-app-server"];

#[test]
fn needs_the_routes_feature_and_a_grant_and_starts_nothing_without_them() {
    local(async {
        for (config, other) in [(on_claude(), ROUTES[1]), (on_codex(), ROUTES[0])] {
            let _only = only_features(&[other]);
            let with = With::default();
            assert_eq!(
                with.prepare(&config).await.err(),
                Some(PlainRuleConnectionRefusal::AgentRouteOff)
            );
            assert!(with.fake.warmed.borrow().is_empty());
        }
        let _on = only_features(&ROUTES);
        let with = With {
            grants: Rc::new(Grants {
                find: Box::new(|_| Ok(None)),
                ..Grants::default()
            }),
            ..With::default()
        };
        assert_eq!(
            with.prepare(&on_claude()).await.err(),
            Some(PlainRuleConnectionRefusal::DisclosureGrantMissing)
        );
        assert!(with.fake.warmed.borrow().is_empty());
        assert_eq!(
            with.grants.queries.borrow()[0].destination,
            "agent:claude-agent-sdk:claude"
        );
    });
}

#[test]
fn starts_the_agent_ahead_of_the_first_question() {
    local(async {
        let _on = only_features(&ROUTES);
        for (config, model, on_a_plan) in [(on_claude(), Some("claude-haiku-5-5"), true), (on_acp(), None, false)] {
            let with = With {
                budget: Rc::new(Calls {
                    durable: true,
                    ..Calls::default()
                }),
                ..With::default()
            };
            assert!(with.prepare(&config).await.unwrap().durable_budget);
            let warmed = with.fake.warmed.borrow();
            assert_eq!(warmed.len(), 1);
            assert_eq!((warmed[0].model.as_deref(), warmed[0].on_a_plan), (model, on_a_plan));
            assert!(warmed[0].system.ends_with("no other words, and no code fence."));
            assert!(with.fake.sent.borrow().is_empty());
        }
    });
}

#[test]
fn only_claude_may_allow_and_only_a_read() {
    let network = PlainRuleJudgeInput {
        action: PlainRuleAction {
            kind: "fetch".into(),
            title: "Network access to example.com (https)".into(),
            targets_verified: true,
            network: Some(PlainRuleNetwork {
                host: "example.com".into(),
                protocol: "https".into(),
            }),
            ..PlainRuleAction::default()
        },
        ..read_input()
    };
    local(async {
        let _on = only_features(&ROUTES);
        assert_eq!(With::default().asked(&on_claude(), read_input()).await, ALLOWED);
        let with = With {
            class: PlainRuleActionClass::Network,
            ..With::default()
        };
        assert_eq!(with.asked(&on_claude(), network).await, ADVISED);
        for own_tools_none in [true, false] {
            let codex = With::session(own_tools_none, AgentAskAccount::Plan);
            assert_eq!(codex.asked(&on_codex(), read_input()).await, ADVISED);
            let acp = With::session(own_tools_none, AgentAskAccount::Unknown);
            assert_eq!(acp.asked(&on_acp(), read_input()).await, ADVISED);
        }
    });
}

#[test]
fn sends_nothing_to_a_session_with_tools_or_off_the_plan() {
    local(async {
        let _on = only_features(&ROUTES);
        for (config, own_tools_none, account) in [
            (on_claude(), false, AgentAskAccount::Plan),
            (on_claude(), true, AgentAskAccount::ApiKey),
            (on_claude(), true, AgentAskAccount::Unknown),
            (on_codex(), true, AgentAskAccount::ApiKey),
            (on_codex(), true, AgentAskAccount::Unknown),
        ] {
            let with = With::session(own_tools_none, account);
            assert_eq!(with.asked(&config, read_input()).await, UNAVAILABLE);
            assert!(with.fake.sent.borrow().is_empty());
        }
    });
}

#[test]
fn takes_only_the_bare_json_answer() {
    local(async {
        let _on = only_features(&ROUTES);
        for (spoken, seen) in [
            (
                (|frame| format!("```json\n{}\n```", answer(frame, "covered"))) as fn(&str) -> String,
                UNAVAILABLE,
            ),
            (|frame| format!("\n {}\u{feff}\n", answer(frame, "covered")), ALLOWED),
        ] {
            let with = With {
                fake: Rc::new(Fake {
                    answer: spoken,
                    ..Fake::default()
                }),
                ..With::default()
            };
            assert_eq!(with.asked(&on_claude(), read_input()).await, seen);
        }
    });
}

#[test]
fn every_setup_of_one_agent_shares_its_daily_budget() {
    local(async {
        let _on = only_features(&ROUTES);
        let with = With::default();
        let limits = json!({ "maxCallsPerDay": 1 });
        let config = |model: &str| json!({ "provider": { "kind": "claude-agent-sdk", "agent": "claude", "model": model }, "limits": limits });
        assert_eq!(with.asked(&config("claude-haiku-5-5"), read_input()).await, ALLOWED);
        assert_eq!(
            with.asked(&config("claude-sonnet-5-6"), read_input()).await,
            UNAVAILABLE
        );
        assert_eq!(with.budget.used.borrow().len(), 1);
        assert_eq!(with.fake.sent.borrow().len(), 1);
    });
}

#[test]
fn sends_nothing_when_the_grant_or_the_feature_goes_while_the_agent_starts() {
    local(async {
        let _on = only_features(&ROUTES);
        let revoked = Rc::new(Cell::new(false));
        let (seen, revoke) = (Rc::clone(&revoked), Rc::clone(&revoked));
        let with = With {
            grants: Rc::new(Grants {
                current_now: Box::new(move || Ok((!seen.get()).then(|| grant_state("g1", FAR)))),
                ..Grants::default()
            }),
            fake: Rc::new(Fake {
                while_starting: Box::new(move || revoke.set(true)),
                ..Fake::default()
            }),
            ..With::default()
        };
        assert_eq!(with.asked(&on_claude(), read_input()).await, UNAVAILABLE);
        assert!(with.fake.sent.borrow().is_empty());

        let unreadable = With {
            grants: Rc::new(Grants {
                current_now: Box::new(|| Err(boom())),
                ..Grants::default()
            }),
            ..With::default()
        };
        assert_eq!(unreadable.asked(&on_claude(), read_input()).await, UNAVAILABLE);
        assert!(unreadable.fake.sent.borrow().is_empty());

        let off = Rc::new(RefCell::new(None));
        let kept = Rc::clone(&off);
        let with = With {
            fake: Rc::new(Fake {
                while_starting: Box::new(move || *kept.borrow_mut() = Some(only_features(&[]))),
                ..Fake::default()
            }),
            ..With::default()
        };
        assert_eq!(with.asked(&on_claude(), read_input()).await, UNAVAILABLE);
        assert!(with.fake.sent.borrow().is_empty());
        off.borrow_mut().take();
    });
}

fn judged(kind: ToolKind, network: Option<JudgedNetwork>) -> permission::PermissionPolicy {
    let rule = JudgedPolicyRule {
        r#match: PermissionRuleMatch {
            kind: Some(kind),
            ..PermissionRuleMatch::default()
        },
        criterion: "Fine.".into(),
        rule_id: "config:0".into(),
        rule_revision: "r1".into(),
        mcp: None,
        network,
        advice: None,
    };
    permission::PermissionPolicy {
        judged: vec![rule],
        ..permission::PermissionPolicy::default()
    }
}

#[test]
fn a_lane_asks_the_person_when_its_judge_only_advises() {
    local(async {
        let _on = only_features(&ROUTES);
        let workspace = TempWorkspace::new();
        workspace.write("a.md", "x");
        let policy = judged(ToolKind::Read, None);
        let now = policy.clone();
        let lane = JudgedLaneOptions {
            judge: With::default().prepare(&on_acp()).await.unwrap().judge,
            command: None,
            reload: Rc::new(move || {
                let now = now.clone();
                Box::pin(async { Ok(now) })
            }),
            reads: true,
            local_host: true,
            io: None,
            redact: Rc::new(str::to_owned),
        };
        let call = PolicyCall {
            title: "Read".into(),
            kind: "read".into(),
            locations: vec![workspace.join("a.md").to_str().unwrap().into()],
            ..PolicyCall::default()
        };
        let context = PermissionEvalContext {
            workspace_cwd: Some(workspace.path().to_str().unwrap().into()),
            protected_paths: Some(ProtectedPaths::default()),
        };
        let answer = lane.decide(&policy, &call, Some(&context), &signal(), None).await;
        let answer = answer.unwrap();
        assert_eq!(answer.decision, PermissionDecision::Ask);
        let said = answer.judged.unwrap();
        assert_eq!((said.verdict.as_str(), said.advisory), ("covered", true));
        assert_eq!(said.rule_id.as_deref(), Some("config:0"));
    });
}

#[test]
fn the_network_lane_does_not_allow_on_advice() {
    local(async {
        let _on = only_features(&ROUTES);
        let policy = judged(ToolKind::Fetch, Some(JudgedNetwork { hosts: None }));
        let with = With {
            class: PlainRuleActionClass::Network,
            ..With::default()
        };
        let now = policy.clone();
        let lane = JudgedNetworkLane {
            judge: with.prepare(&on_claude()).await.unwrap().judge,
            reload: Rc::new(move || {
                let now = now.clone();
                Box::pin(async { Ok(now) })
            }),
            explain: Rc::new(|_| PermissionExplanation::new(PermissionDecision::Ask, PermissionBasis::Default)),
            redact: Rc::new(str::to_owned),
        };
        let call = JudgedNetworkCall {
            host: "example.com".into(),
            protocol: "https".into(),
            request: PolicyCall {
                title: "example.com".into(),
                kind: "fetch".into(),
                ..PolicyCall::default()
            },
            ctx: None,
        };
        let answer = lane.decide(&policy, &call, &signal()).await;
        assert!(!answer.allowed());
        let said = answer.judged().unwrap();
        assert_eq!(
            (said.kind, said.verdict.as_str(), said.advisory),
            (Some(JudgedKind::Network), "covered", true)
        );
    });
}
