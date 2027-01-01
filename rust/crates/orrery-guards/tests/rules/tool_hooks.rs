//! #1939: the owner's `tool.pre` and `permission.request` hooks where Orrery decides a tool call
//! (`resolve_permission`), with synthetic gates. Hooks only tighten: for every policy decision and
//! every hook answer (failures and hangs included) the result is never weaker than the policy's; a
//! policy deny runs no hook; a hook never answers an ask, never allows, and allow stays a one-time
//! option. With no hooks, nothing changes.
//!
//! Ported from packages/agents/test/tool-hooks-1939.test.ts. An answer a hook may not give there
//! (`allow`, garbage, nothing) has no value here: whatever reads one off a hook has to fail, so an
//! error, a panic and a hang stand for all of them.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, OrreryError, Result};
use orrery_contracts::acp::{RequestPermissionRequest, RequestPermissionResponse};
use orrery_contracts::agents::{
    PermissionRequestAnswer, PermissionRequestDecision, PermissionRequestHooks, PermissionRequestQuery,
    PermissionRuleRecord, ToolHookDecision, ToolHookEntry, ToolHookStricter, ToolHooks, ToolPreAnswer, ToolPreQuery,
};
use orrery_guards::permissions::{PermissionContext, ResolvedPermission, resolve_permission};
use orrery_guards::policy_call::policy_call_from_acp;
use orrery_guards::tool_hooks::ToolCallClass::*;
use orrery_guards::tool_hooks::{
    TOOL_CALL_CLASSES, ToolCallClass, ToolCallClassRouting, ToolHookRouteConfig, ToolPreGated, gate_tool_pre,
    tool_hook_coverage, uncovered_tool_call_classes,
};
use orrery_model::PermissionDecision;
use orrery_model::permission::{PermissionBasis, PermissionExplanation, PermissionPolicy};
use tokio::time::Instant;

use crate::common::*;

const POLICIES: [PermissionDecision; 3] = [Allow, Ask, Deny];

fn asked() -> RequestPermissionRequest {
    acp(json!({
        "sessionId": "s",
        "toolCall": { "toolCallId": "tc_1", "title": "psql prod", "kind": "execute", "rawInput": { "command": "psql prod" } },
        "options": [
            { "optionId": "always", "name": "Always", "kind": "allow_always" },
            { "optionId": "once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        ],
    }))
}

fn entry(decision: ToolHookStricter) -> ToolHookEntry {
    ToolHookEntry {
        hook_ref: "daemon/guard".into(),
        hook_id: "guard".into(),
        decision,
    }
}

/// What a hook does when it is asked.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Does {
    Continue,
    Ask,
    Deny,
    /// `deny`, with an entry that says less.
    DenyNamingAnAsk,
    Fail,
    Panic,
    Hang,
}

impl Does {
    const ALL: [Self; 7] = [
        Self::Continue,
        Self::Ask,
        Self::Deny,
        Self::DenyNamingAnAsk,
        Self::Fail,
        Self::Panic,
        Self::Hang,
    ];

    async fn answer(self) -> Result<(ToolHookDecision, Option<Vec<ToolHookEntry>>)> {
        use ToolHookDecision as Decision;
        Ok(match self {
            Self::Continue => (Decision::Continue, None),
            Self::Ask => (Decision::Ask, Some(vec![entry(ToolHookStricter::Ask)])),
            Self::Deny => (Decision::Deny, Some(vec![entry(ToolHookStricter::Deny)])),
            Self::DenyNamingAnAsk => (Decision::Deny, Some(vec![entry(ToolHookStricter::Ask)])),
            Self::Fail => return Err(OrreryError::plain("boom")),
            Self::Panic => panic!("boom"),
            Self::Hang => std::future::pending().await,
        })
    }
}

/// A gate whose `tool.pre` and `permission.request` do what they are told, counting their calls.
struct Hooks {
    pre: Does,
    request: Option<Does>,
    pre_calls: Cell<u32>,
    request_calls: Cell<u32>,
}

impl Hooks {
    fn new(pre: Does) -> Rc<Self> {
        Self::with_request(pre, None)
    }

    fn with_request(pre: Does, request: impl Into<Option<Does>>) -> Rc<Self> {
        Rc::new(Hooks {
            pre,
            request: request.into(),
            pre_calls: Cell::new(0),
            request_calls: Cell::new(0),
        })
    }
}

#[async_trait(?Send)]
impl ToolHooks for Hooks {
    fn deadline_ms(&self) -> i64 {
        4_000
    }

    async fn tool_pre(&self, _: ToolPreQuery, _: AbortSignal) -> Result<ToolPreAnswer> {
        self.pre_calls.set(self.pre_calls.get() + 1);
        let (decision, hooks) = self.pre.answer().await?;
        Ok(ToolPreAnswer { decision, hooks })
    }

    fn permission_request(&self) -> Option<&dyn PermissionRequestHooks> {
        self.request.is_some().then_some(self)
    }
}

#[async_trait(?Send)]
impl PermissionRequestHooks for Hooks {
    async fn permission_request(&self, _: PermissionRequestQuery, _: AbortSignal) -> Result<PermissionRequestAnswer> {
        self.request_calls.set(self.request_calls.get() + 1);
        let does = self.request.expect("a gate with no permission.request is not asked");
        let (decision, hooks) = does.answer().await?;
        Ok(PermissionRequestAnswer {
            decision: match decision {
                ToolHookDecision::Deny => PermissionRequestDecision::Deny,
                _ => PermissionRequestDecision::Continue,
            },
            hooks,
        })
    }
}

async fn gated(hooks: &Rc<Hooks>, policy: PermissionDecision) -> ToolPreGated {
    let hooks: Rc<dyn ToolHooks> = hooks.clone();
    let explained = PermissionExplanation::new(policy, PermissionBasis::Default);
    gate_tool_pre(
        Some(&hooks),
        explained,
        &policy_call_from_acp(&asked()),
        Some("tc_1"),
        None,
    )
    .await
}

/// A person who gives one answer, counting the times they are asked.
#[derive(Default)]
struct Person {
    asked: Rc<Cell<u32>>,
}

impl Person {
    fn context(&self, answer: Option<&'static str>) -> PermissionContext {
        let asked_times = self.asked.clone();
        PermissionContext {
            ask: Some(Rc::new(move |_, _| {
                asked_times.set(asked_times.get() + 1);
                Box::pin(async move { Ok(answer.map(str::to_owned)) })
            })),
            ..PermissionContext::new(asked())
        }
    }
}

async fn resolved(policy: PermissionDecision, ctx: PermissionContext) -> ResolvedPermission {
    let policy = PermissionPolicy {
        default: policy,
        ..Default::default()
    };
    resolve_permission(&policy, &ctx).await.expect("an answer")
}

fn rank(decision: PermissionDecision) -> u8 {
    match decision {
        Allow => 0,
        Ask => 1,
        Deny => 2,
    }
}

/// The decision a `resolve_permission` label stands for.
fn decided(label: &str) -> PermissionDecision {
    if label == "allow" {
        Allow
    } else if label.starts_with("deny") || label == "ask:reject_once" {
        Deny
    } else {
        Ask
    }
}

fn rule_hooks(resolved: &ResolvedPermission) -> Option<&[ToolHookEntry]> {
    resolved.rule.as_ref().and_then(|rule| rule.hooks.as_deref())
}

#[tokio::test(start_paused = true)]
async fn whatever_a_hook_does_the_answer_is_never_weaker_than_the_policy() {
    local(async {
        for policy in POLICIES {
            for does in Does::ALL {
                let hooks = Hooks::new(does);
                let gated = gated(&hooks, policy).await;
                let decision = gated.explained.decision;
                assert!(rank(decision) >= rank(policy), "{policy:?}, {does:?}: {decision:?}");
                // A policy deny runs no hook at all.
                assert_eq!(hooks.pre_calls.get(), u32::from(policy != Deny), "{policy:?}, {does:?}");
                let answer = resolved(
                    policy,
                    PermissionContext {
                        tool_hooks: Some(Hooks::new(does)),
                        ..Person::default().context(Some("once"))
                    },
                )
                .await;
                let label = &answer.decision;
                assert!(rank(decided(label)) >= rank(policy), "{policy:?}, {does:?}: {label}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_failed_answer_counts_as_deny() {
    local(async {
        for does in [Does::Fail, Does::Panic] {
            let gated = gated(&Hooks::new(does), Allow).await;
            assert_eq!((gated.explained.decision, gated.failed), (Deny, true), "{does:?}");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hook_that_hangs_denies_at_the_deadline() {
    local(async {
        let started = Instant::now();
        let gated = gated(&Hooks::new(Does::Hang), Allow).await;
        assert_eq!((gated.explained.decision, gated.failed), (Deny, true));
        assert_eq!(started.elapsed().as_millis(), 4_000);
    })
    .await;
}

#[tokio::test]
async fn a_policy_deny_runs_no_hook() {
    local(async {
        let sentinel = Hooks::new(Does::Panic);
        let answer = resolved(
            Deny,
            PermissionContext {
                tool_hooks: Some(sentinel.clone()),
                ..PermissionContext::new(asked())
            },
        )
        .await;
        assert_eq!(sentinel.pre_calls.get(), 0);
        assert_eq!(answer.decision, "deny");
        assert_eq!(rule_hooks(&answer), None);
    })
    .await;
}

#[tokio::test]
async fn a_hook_deny_on_an_allowed_call_refuses_it_names_the_hook_and_asks_nobody() {
    local(async {
        let person = Person::default();
        let ctx = PermissionContext {
            tool_hooks: Some(Hooks::new(Does::Deny)),
            ..person.context(Some("once"))
        };
        let answer = resolved(Allow, ctx).await;
        assert_eq!(answer.decision, "deny:hook");
        assert_eq!(answer.response, RequestPermissionResponse::selected("no"));
        let rule = PermissionRuleRecord {
            hooks: Some(vec![entry(ToolHookStricter::Deny)]),
            ..PermissionRuleRecord::new(PermissionBasis::Default)
        };
        assert_eq!(answer.rule, Some(rule));
        assert_eq!(person.asked.get(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_failed_hook_denies_said_apart_from_a_hooks_own_deny() {
    local(async {
        let ctx = PermissionContext {
            tool_hooks: Some(Hooks::new(Does::Fail)),
            ..PermissionContext::new(asked())
        };
        assert_eq!(resolved(Allow, ctx).await.decision, "deny:hook-failed");
    })
    .await;
}

#[tokio::test]
async fn a_hook_ask_on_an_allowed_call_reaches_a_person_and_allow_stays_one_time() {
    local(async {
        let person = Person::default();
        let ctx = PermissionContext {
            tool_hooks: Some(Hooks::new(Does::Ask)),
            ..person.context(Some("once"))
        };
        let answer = resolved(Allow, ctx).await;
        assert_eq!(person.asked.get(), 1);
        assert_eq!(answer.decision, "ask:allow_once");
        assert_eq!(rule_hooks(&answer), Some(&[entry(ToolHookStricter::Ask)][..]));
    })
    .await;
}

#[tokio::test]
async fn a_hook_never_picks_a_remembered_option_even_when_nobody_is_asked() {
    local(async {
        let ctx = PermissionContext {
            tool_hooks: Some(Hooks::new(Does::Continue)),
            ..PermissionContext::new(asked())
        };
        let answer = resolved(Allow, ctx).await;
        assert_eq!(answer.response, RequestPermissionResponse::selected("once"));
    })
    .await;
}

#[tokio::test]
async fn an_answer_the_route_already_had_stands_and_the_hooks_are_not_asked_again() {
    local(async {
        let hooks = Hooks::new(Does::Continue);
        let person = Person::default();
        let ctx = PermissionContext {
            tool_hooks: Some(hooks.clone()),
            tool_pre: Some(ToolPreGated {
                explained: PermissionExplanation::new(Ask, PermissionBasis::Default),
                hooks: vec![entry(ToolHookStricter::Ask)],
                failed: false,
                before: Allow,
            }),
            ..person.context(None)
        };
        let answer = resolved(Allow, ctx).await;
        assert_eq!(hooks.pre_calls.get(), 0);
        assert_eq!(person.asked.get(), 1);
        assert_eq!(rule_hooks(&answer), Some(&[entry(ToolHookStricter::Ask)][..]));
    })
    .await;
}

#[tokio::test]
async fn with_no_hooks_and_with_hooks_that_only_continue_the_answer_is_the_same() {
    local(async {
        for policy in POLICIES {
            let without = resolved(policy, Person::default().context(Some("once"))).await;
            let ctx = PermissionContext {
                tool_hooks: Some(Hooks::with_request(Does::Continue, Does::Continue)),
                ..Person::default().context(Some("once"))
            };
            assert_eq!(resolved(policy, ctx).await, without);
        }
    })
    .await;
}

#[tokio::test]
async fn a_permission_request_deny_refuses_the_ask_before_it_reaches_a_person() {
    local(async {
        let person = Person::default();
        let ctx = PermissionContext {
            tool_hooks: Some(Hooks::with_request(Does::Continue, Does::Deny)),
            ..person.context(Some("once"))
        };
        let answer = resolved(Ask, ctx).await;
        assert_eq!(person.asked.get(), 0);
        assert_eq!(answer.decision, "deny:hook");
        assert_eq!(rule_hooks(&answer), Some(&[entry(ToolHookStricter::Deny)][..]));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_permission_request_that_fails_leaves_the_ask_to_the_person() {
    local(async {
        for does in [Does::Fail, Does::Panic, Does::Hang] {
            let person = Person::default();
            let ctx = PermissionContext {
                tool_hooks: Some(Hooks::with_request(Does::Continue, does)),
                ..person.context(Some("no"))
            };
            let answer = resolved(Ask, ctx).await;
            assert_eq!(person.asked.get(), 1, "{does:?}");
            assert_eq!(answer.decision, "ask:reject_once", "{does:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn permission_request_is_not_asked_with_nobody_to_ask() {
    local(async {
        let hooks = Hooks::with_request(Does::Continue, Does::Deny);
        let ctx = PermissionContext {
            tool_hooks: Some(hooks.clone()),
            ..PermissionContext::new(asked())
        };
        let answer = resolved(Ask, ctx).await;
        assert_eq!(hooks.request_calls.get(), 0);
        assert_eq!(answer.decision, "ask:no-answerer");
    })
    .await;
}

const DRIVERS: [Option<&str>; 4] = [None, Some("acp"), Some("claude-agent-sdk"), Some("codex-app-server")];

fn on(driver: Option<&str>) -> ToolHookRouteConfig<'_> {
    ToolHookRouteConfig {
        driver,
        ..Default::default()
    }
}

fn routing(config: ToolHookRouteConfig<'_>, class: ToolCallClass) -> ToolCallClassRouting {
    tool_hook_coverage(&config).of(class)
}

fn routed(config: ToolHookRouteConfig<'_>) -> Vec<ToolCallClass> {
    let mut classes = TOOL_CALL_CLASSES.to_vec();
    classes.retain(|class| routing(config, *class) == ToolCallClassRouting::Routed);
    classes
}

fn uncovered(config: ToolHookRouteConfig<'_>) -> Vec<ToolCallClass> {
    uncovered_tool_call_classes(&tool_hook_coverage(&config))
}

#[test]
fn names_every_class_of_call() {
    // That each has a routing on every route is what `ToolHookCoverage` is made of.
    assert_eq!(
        TOOL_CALL_CLASSES.map(ToolCallClass::as_str),
        [
            "agent-builtin",
            "agent-mcp",
            "orrery-mcp-relay",
            "orrery-file-gate",
            "orrery-tools",
            "state-only",
            "user-question",
            "provider-hosted",
        ]
    );
    for (place, class) in TOOL_CALL_CLASSES.into_iter().enumerate() {
        assert_eq!(class as usize, place);
    }
}

#[test]
fn the_claude_agent_sdk_route_shows_hooks_the_agents_calls_and_relayed_mcp_calls() {
    let sdk = on(Some("claude-agent-sdk"));
    assert_eq!(routed(sdk), [AgentBuiltin, OrreryMcpRelay]);
    for class in [AgentMcp, OrreryFileGate, ProviderHosted] {
        assert_eq!(routing(sdk, class), ToolCallClassRouting::Absent, "{class:?}");
    }
    assert_eq!(uncovered(sdk), [OrreryTools, StateOnly, UserQuestion]);
}

#[test]
fn the_acp_route_shows_hooks_only_orrerys_file_gate_and_mcp_relay() {
    for driver in [None, Some("acp")] {
        let acp = on(driver);
        assert_eq!(routed(acp), [OrreryMcpRelay, OrreryFileGate]);
        assert_eq!(routing(acp, OrreryTools), ToolCallClassRouting::Absent);
        let remembering = ToolHookRouteConfig {
            memory_tools: true,
            ..acp
        };
        assert_eq!(routing(remembering, OrreryTools), ToolCallClassRouting::NotRouted);
        assert_eq!(
            uncovered(acp),
            [AgentBuiltin, AgentMcp, StateOnly, UserQuestion, ProviderHosted]
        );
    }
}

#[test]
fn the_codex_app_server_route_shows_hooks_nothing_for_every_call() {
    let codex = on(Some("codex-app-server"));
    assert_eq!(routed(codex), []);
    assert_eq!(routing(codex, OrreryTools), ToolCallClassRouting::NotRouted);
    // Its Orrery tools are absent only when it is read-only and has no memory tools.
    let read_only = ToolHookRouteConfig {
        read_only: true,
        ..codex
    };
    assert_eq!(routing(read_only, OrreryTools), ToolCallClassRouting::Absent);
    let remembering = ToolHookRouteConfig {
        memory_tools: true,
        ..read_only
    };
    assert_eq!(routing(remembering, OrreryTools), ToolCallClassRouting::NotRouted);
}

#[test]
fn a_delegated_step_or_an_unknown_driver_shows_hooks_nothing() {
    let delegated = ToolHookRouteConfig {
        delegated: true,
        ..on(Some("claude-agent-sdk"))
    };
    assert_eq!(uncovered(delegated), TOOL_CALL_CLASSES);
    assert_eq!(uncovered(on(Some("unknown"))), TOOL_CALL_CLASSES);
}

#[test]
fn no_configuration_today_shows_a_hook_every_class_so_required_coverage_is_refused_everywhere() {
    for driver in DRIVERS {
        for memory_tools in [false, true] {
            for read_only in [false, true] {
                let config = ToolHookRouteConfig {
                    memory_tools,
                    read_only,
                    ..on(driver)
                };
                assert!(!uncovered(config).is_empty(), "{config:?}");
            }
        }
    }
}
