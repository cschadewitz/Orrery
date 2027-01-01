//! `hooks-tools-1943.test.ts`: `mcp` and `orrery` hooks through the dispatcher and the gates.
//!
//! - An `orrery` hook's call is made as the principal that trusted it, with `via: { hook, delivery }`,
//!   and acts on the triggering run only: another run, a disallowed tool and a run tool without a run
//!   are refused at call too, and nothing is called.
//! - An `mcp` call asks the trusting principal's grant afresh: an ungranted server is refused at call
//!   with nothing called, and a grant gone between that check and the call calls nothing.
//! - Trust is bound at the call: a revocation or re-trust after the intent calls nothing and records
//!   the attempt as not sent (`failed: untrusted`, final; never `uncertain`).
//! - Observe `mcp` deliveries go through the effect outbox; a restart between the call and its outcome
//!   calls once more under the same delivery id.
//! - At a gate a tool hook only tightens: success is `continue`, anything else its failure decision.
//! - No tool output, argument literal or error text reaches the journal, the outbox, `hook.ran` or a
//!   problem report (canary).

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use orrery_base::{AbortSignal, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::model::PermissionBasis;
use orrery_contracts::agents::tool_hooks::{ToolHookCall, ToolHookDecision, ToolHooks, ToolPreDecision, ToolPreQuery};
use orrery_core::hooks::{DeclaredHook, HOOK_LIMITS, HookDecisionValue as Decision, HookOrreryToolKind};
use orrery_hooks::hook_runner::{HookHttpSent, HookMcpAnswer};
use orrery_hooks::hooks::*;
use orrery_hooks::lifecycle::{LifecycleEventIds, LifecycleGateRunner, RawLifecycleEvent, gate_event};
use orrery_js::json::{stringify, to_value};
use orrery_model::HookEventName as Event;
use orrery_store::{
    EffectState, HOOK_MCP_EFFECT_OUTBOX_DIR, HookMcpEffectOutbox, HookMcpEffectView, hook_mcp_effect_record_schema,
};
use orrery_testkit::{local, until};

use crate::fixtures::{Events, RUN, STEP};
use crate::harness::*;
use crate::support::*;

/// Synthetic: no real credential or output.
const CANARY: &str = "SYNTHETIC-CANARY-HOOK1943-r8vK3pQ1mZ6tY2wE";
const OTHER_RUN: &str = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0X";

fn object(value: Json) -> JsonObject {
    value.as_object().unwrap().clone()
}

/// An MCP server stub: every use asked about, and every call it saw.
#[derive(Default)]
struct McpServer {
    calls: Rc<RefCell<Vec<HookMcpCall>>>,
    uses: Rc<RefCell<Vec<HookMcpUse>>>,
}

type McpAnswer = LocalBoxFuture<'static, Result<HookMcpAnswer>>;

fn answered(is_error: bool) -> McpAnswer {
    let content = json!([{ "type": "text", "text": CANARY }]);
    let over_bound = false;
    Box::pin(async move {
        Ok(HookMcpAnswer {
            is_error,
            content,
            over_bound,
        })
    })
}

/// A grant that says `stands` whenever it is asked again.
fn given(stands: HookGrantStands) -> HookToolGrant {
    HookToolGrant::Granted(HookGrantHeld {
        still: Rc::new(move || stands),
        prepared: Rc::new(()),
    })
}

impl McpServer {
    /// `alice` holds `pager`, and every call answers with the canary.
    fn settings(&self) -> HookMcpSettings {
        self.answering(|| answered(false))
    }

    fn answering(&self, answer: impl Fn() -> McpAnswer + 'static) -> HookMcpSettings {
        let calls = self.calls.clone();
        HookMcpSettings {
            grant: self.granting(|_| given(HookGrantStands::Yes)),
            call: Rc::new(move |call| {
                calls.borrow_mut().push(call);
                answer()
            }),
        }
    }

    fn granting(
        &self,
        grant: impl Fn(&HookMcpUse) -> HookToolGrant + 'static,
    ) -> Rc<dyn Fn(HookMcpUse) -> LocalBoxFuture<'static, Result<HookToolGrant>>> {
        let uses = self.uses.clone();
        Rc::new(move |asked| {
            let granted = grant(&asked);
            uses.borrow_mut().push(asked);
            Box::pin(async move { Ok(granted) })
        })
    }

    fn count(&self) -> usize {
        self.calls.borrow().len()
    }
}

/// The daemon's executor stub: records each call, and calls `confirm` last, as the daemon does.
#[derive(Clone, Default)]
struct Executor {
    made: Rc<RefCell<Vec<HookOrreryCall>>>,
    refused: Rc<Cell<usize>>,
}

impl Executor {
    fn settings(&self) -> HookOrrerySettings {
        self.after(|| {})
    }

    /// Its dispatch does `first` before its last check.
    fn after(&self, first: impl Fn() + 'static) -> HookOrrerySettings {
        let executor = self.clone();
        HookOrrerySettings {
            execute: Rc::new(move |call| {
                first();
                let answer = if (call.confirm)() {
                    executor.made.borrow_mut().push(call);
                    HookOrreryAnswer::Answered {
                        result: json!({ "text": CANARY }),
                    }
                } else {
                    executor.refused.set(executor.refused.get() + 1);
                    HookOrreryAnswer::Refused {
                        code: HookToolFailure::Untrusted,
                        sent: HookHttpSent::No,
                    }
                };
                Box::pin(async move { Ok(answer) })
            }),
        }
    }
}

/// A dispatcher of `hook`, trusted, over the fixture's store.
struct Observed<'a> {
    fixture: &'a Fixture,
    hook: DeclaredHook,
    grants: Rc<Grants>,
    events: Rc<Events>,
    ran: Rc<RefCell<Vec<HookRan>>>,
}

impl<'a> Observed<'a> {
    fn new(fixture: &'a Fixture, hook: DeclaredHook) -> Self {
        Observed {
            fixture,
            grants: Grants::of(std::slice::from_ref(&hook)),
            hook,
            events: recorded_events(),
            ran: Rc::default(),
        }
    }

    fn outbox(&self) -> HookMcpEffectOutbox {
        outbox(self.fixture, HOOK_MCP_EFFECT_OUTBOX_DIR, hook_mcp_effect_record_schema)
    }

    /// Each effect's attempt, state and reason.
    async fn effect_ends(&self) -> Vec<(i64, EffectState, Option<&'static str>)> {
        let end = |view: &HookMcpEffectView| {
            let ended = view.outcome.as_ref().or(view.uncertain.as_ref());
            let reason = ended.and_then(|ended| ended.reason).map(|reason| reason.as_str());
            (view.intent.attempt, view.state, reason)
        };
        effects(&self.outbox()).await.iter().map(end).collect()
    }

    async fn boot(&self, boot_id: &str, mcp: Option<HookMcpSettings>, orrery: Option<HookOrrerySettings>) -> Harness {
        let ran = self.ran.clone();
        let hooks = vec![self.hook.clone()];
        let setup = Setup::over(self.fixture, hooks, Runner::new().run(), self.events.clone()).with(|options| {
            let now = Rc::new(orrery_js::date::now_iso);
            options.boot_id = boot_id.to_owned();
            options.setup.trust = self.grants.clone();
            options.mcp_effects = Some(HookMcpEffects::new(self.outbox(), now, None));
            options.setup.mcp = mcp;
            options.setup.orrery = orrery;
            options.backoff_ms = Some(Rc::new(|_| 1));
            options.ran = Some(Rc::new(move |told| ran.borrow_mut().push(told)));
        });
        setup.build().await
    }

    /// Deliver the run's start to a daemon, to its end.
    async fn deliver(&self, mcp: Option<HookMcpSettings>, orrery: Option<HookOrrerySettings>) -> Harness {
        let daemon = self.boot("boot-1", mcp, orrery).await;
        daemon.accept(Event::RunStarted).await;
        daemon.dispatcher.settled().await;
        daemon
    }

    /// Restart the daemon, which recovers what the one before it left.
    async fn restart(&self, boot_id: &str, mcp: HookMcpSettings) -> Harness {
        let daemon = self.boot(boot_id, Some(mcp), None).await;
        daemon.dispatcher.recover(Vec::new()).await;
        daemon.dispatcher.settled().await;
        daemon
    }

    fn handlers(&self) -> Vec<&'static str> {
        let ran = self.ran.borrow();
        ran.iter().map(|ran| ran.handler.unwrap().as_str()).collect()
    }

    fn stored(&self) -> String {
        files_text(Path::new(&self.fixture.store_dir))
    }
}

const UNTRUSTED: (&str, Option<&str>, i64) = ("failed", Some("untrusted"), 1);

mod orrery_hooks_act_as_the_trusting_principal_on_the_triggering_run_only {
    use super::*;

    fn at_start(orrery: Json) -> DeclaredHook {
        hook("stop", json!({ "event": "run.started", "orrery": orrery }))
    }

    #[test]
    fn cancels_the_triggering_run_as_the_principal_that_trusted_it_and_says_through_which_hook() {
        local(async {
            let fixture = Fixture::new();
            let cancel = json!({ "tool": "cancel_run", "input": { "reason": "policy" } });
            let stop = Observed::new(&fixture, at_start(cancel));
            let executor = Executor::default();
            let daemon = stop.deliver(None, Some(executor.settings())).await;
            let delivery = &daemon.journaled().await[0];
            assert_eq!(end(delivery), ("succeeded", None, 1));
            let made = executor.made.borrow();
            assert_eq!(made.len(), 1);
            let call = &made[0];
            assert_eq!(
                (call.principal_id.as_str(), call.tool.as_str()),
                ("alice", "cancel_run")
            );
            assert_eq!(call.kind, HookOrreryToolKind::Run);
            assert_eq!(call.run_id.as_deref(), Some(RUN));
            let arguments = json!({ "reason": "policy", "runId": RUN });
            assert_eq!(Json::Object(call.arguments.clone()), arguments);
            assert_eq!(
                (call.target.workspace_id.as_str(), call.target.instance_id.as_str()),
                ("ws_1", "inst_1")
            );
            assert_eq!(
                (call.via.hook.as_str(), &call.via.delivery),
                ("daemon/stop", &delivery.delivery_id)
            );
            assert_eq!(stop.handlers(), ["orrery"]);
            // The tool's answer is measured and dropped.
            assert!(!stop.stored().contains(CANARY));
        });
    }

    #[test]
    fn reads_with_the_triggering_run_as_its_run_id_and_nothing_else() {
        local(async {
            let fixture = Fixture::new();
            let list = json!({ "tool": "list_steps", "input": { "runId": { "field": "run.id" } } });
            let read = Observed::new(&fixture, at_start(list));
            let executor = Executor::default();
            read.deliver(None, Some(executor.settings())).await;
            let made = executor.made.borrow();
            assert_eq!(made.len(), 1);
            assert_eq!(made[0].kind, HookOrreryToolKind::Read);
            assert_eq!(Json::Object(made[0].arguments.clone()), json!({ "runId": RUN }));
        });
    }

    #[test]
    fn refuses_at_call_another_run_a_run_tool_with_no_run_and_a_tool_not_allowed() {
        local(async {
            let executor = Executor::default();
            let call = async |tool: &str, run_id: Option<&str>, input: Json| {
                let request = HookOrreryRequest {
                    hook_ref: "daemon/stop".to_owned(),
                    event: Event::RunStarted,
                    delivery_id: "hd_0123456789ABCDEFGHJKMNPQRS".to_owned(),
                    tool: tool.to_owned(),
                    input: object(input),
                    target: HookOrreryTarget {
                        workspace_id: "ws_1".to_owned(),
                        instance_id: "inst_1".to_owned(),
                    },
                    run_id: run_id.map(str::to_owned),
                    principal_id: "alice".to_owned(),
                    timeout_seconds: 5,
                };
                let options = HookToolCallOptions {
                    confirm_trust: Rc::new(|| Ok(())),
                    before_send: None,
                    signal: None,
                };
                let result = run_hook_orrery(request, &executor.settings(), options).await;
                assert_eq!(
                    (result.outcome, result.sent),
                    (HookToolOutcome::Failed, HookHttpSent::No)
                );
                result.failure.unwrap()
            };
            let other = json!({ "runId": OTHER_RUN });
            let refused = HookToolFailure::RunNotAllowed;
            assert_eq!(call("cancel_run", Some(RUN), other.clone()).await, refused);
            assert_eq!(call("list_steps", Some(RUN), other).await, refused);
            assert_eq!(call("cancel_run", None, json!({})).await, refused);
            for tool in [
                "start_workflow",
                "respond_to_approval",
                "publish_workflow_draft",
                "pause",
            ] {
                let failure = call(tool, Some(RUN), json!({})).await;
                assert_eq!(failure, HookToolFailure::ToolNotAllowed, "{tool}");
            }
            assert_eq!((executor.made.borrow().len(), executor.refused.get()), (0, 0));
        });
    }

    #[test]
    fn trust_lost_just_before_the_call_calls_nothing_and_is_never_retried() {
        local(async {
            let revoke: fn(&Grants, &DeclaredHook) = |grants, hook| grants.revoke(hook);
            // Another grant of the same definition.
            let trust_again: fn(&Grants, &DeclaredHook) =
                |grants, hook| grants.grant(hook, "t", "2026-12-12T00:00:00.000Z");
            for change in [revoke, trust_again] {
                let fixture = Fixture::new();
                let stop = Observed::new(&fixture, at_start(json!({ "tool": "cancel_run" })));
                let (grants, hook) = (stop.grants.clone(), stop.hook.clone());
                // The grant goes while the daemon dispatches: its executor's last check refuses.
                let executor = Executor::default();
                let changing = executor.after(move || change(&grants, &hook));
                let daemon = stop.deliver(None, Some(changing)).await;
                assert_eq!((executor.made.borrow().len(), executor.refused.get()), (0, 1));
                assert_eq!(end(&daemon.journaled().await[0]), UNTRUSTED);
            }
        });
    }

    #[test]
    fn is_skipped_never_called_without_an_executor() {
        local(async {
            let fixture = Fixture::new();
            let stop = Observed::new(&fixture, at_start(json!({ "tool": "cancel_run" })));
            let daemon = stop.deliver(None, None).await;
            let skipped = ("skipped", Some("handler-unavailable"), 0);
            assert_eq!(end(&daemon.journaled().await[0]), skipped);
        });
    }
}

mod mcp_hooks_use_a_server_granted_to_the_trusting_principal_through_the_outbox {
    use super::*;

    fn page(input: Json) -> DeclaredHook {
        let mcp = json!({ "server": "pager", "tool": "page", "input": input });
        hook("page", json!({ "event": "run.started", "mcp": mcp }))
    }

    #[test]
    fn calls_the_tool_with_the_templates_input_the_intent_durable_first_and_one_outcome_after() {
        local(async {
            let fixture = Fixture::new();
            let input = json!({ "run": { "field": "run.id" }, "delivery": { "field": "deliveryId" }, "level": "high" });
            let paging = Observed::new(&fixture, page(input));
            let server = McpServer::default();
            let daemon = paging.deliver(Some(server.settings()), None).await;
            let delivery = &daemon.journaled().await[0];
            assert_eq!(end(delivery), ("succeeded", None, 1));
            let effect = effects(&paging.outbox()).await.remove(0);
            let uses = server.uses.borrow();
            assert_eq!(uses.len(), 1);
            assert_eq!(
                (uses[0].principal_id.as_str(), uses[0].server.as_str()),
                ("alice", "pager")
            );
            let calls = server.calls.borrow();
            assert_eq!(calls.len(), 1);
            let call = &calls[0];
            assert_eq!((call.server.as_str(), call.tool.as_str()), ("pager", "page"));
            assert_eq!(call.principal_id, "alice");
            let sent = json!({ "run": RUN, "delivery": delivery.delivery_id, "level": "high" });
            assert_eq!(Json::Object(call.arguments.clone()), sent);
            assert_eq!(effect.state, EffectState::Success);
            let intent = &effect.intent;
            assert_eq!(
                (intent.server.as_str(), intent.tool.as_str(), intent.attempt),
                ("pager", "page", 1)
            );
            assert_eq!(intent.delivery_id, delivery.delivery_id);
            assert_eq!(paging.handlers(), ["mcp"]);
        });
    }

    #[test]
    fn a_server_not_granted_to_the_principal_is_refused_at_call_with_nothing_called_or_intended() {
        local(async {
            let fixture = Fixture::new();
            let paging = Observed::new(&fixture, page(json!({})));
            let server = McpServer::default();
            let ungranted = HookMcpSettings {
                grant: server.granting(|_| HookToolGrant::NotGranted),
                ..server.settings()
            };
            let daemon = paging.deliver(Some(ungranted), None).await;
            assert_eq!(server.count(), 0);
            let refused = ("failed", Some("server-not-granted"), 1);
            assert_eq!(end(&daemon.journaled().await[0]), refused);
            assert_eq!(paging.effect_ends().await, []);
        });
    }

    #[test]
    fn a_grant_gone_between_its_check_and_the_call_calls_nothing() {
        local(async {
            let fixture = Fixture::new();
            let paging = Observed::new(&fixture, page(json!({})));
            let server = McpServer::default();
            let gone = HookMcpSettings {
                grant: server.granting(|_| given(HookGrantStands::No)),
                ..server.settings()
            };
            let daemon = paging.deliver(Some(gone), None).await;
            assert_eq!(server.count(), 0);
            let refused = ("failed", Some("server-not-granted"), 1);
            assert_eq!(end(&daemon.journaled().await[0]), refused);
            let unsent = (1, EffectState::Failed, Some("server-not-granted"));
            assert_eq!(paging.effect_ends().await, [unsent]);
        });
    }

    #[test]
    fn a_trust_revoked_after_the_trust_check_calls_nothing_and_is_final() {
        local(async {
            let fixture = Fixture::new();
            let paging = Observed::new(&fixture, page(json!({})));
            let server = McpServer::default();
            let (grants, hook) = (paging.grants.clone(), paging.hook.clone());
            let revoking = HookMcpSettings {
                grant: server.granting(move |_| {
                    grants.revoke(&hook);
                    given(HookGrantStands::Yes)
                }),
                ..server.settings()
            };
            let daemon = paging.deliver(Some(revoking), None).await;
            assert_eq!(server.count(), 0);
            assert_eq!(end(&daemon.journaled().await[0]), UNTRUSTED);
            // The intent was recorded, and the outcome says nothing was sent: never uncertain.
            let unsent = (1, EffectState::Failed, Some("untrusted"));
            assert_eq!(paging.effect_ends().await, [unsent]);
        });
    }

    #[test]
    fn a_tool_error_is_final_and_its_text_is_never_kept() {
        local(async {
            let fixture = Fixture::new();
            let paging = Observed::new(&fixture, page(json!({})));
            let server = McpServer::default();
            let daemon = paging.deliver(Some(server.answering(|| answered(true))), None).await;
            assert_eq!(server.count(), 1);
            assert_eq!(end(&daemon.journaled().await[0]), ("failed", Some("tool-error"), 1));
            assert!(!paging.stored().contains(CANARY));
        });
    }

    #[test]
    fn a_transport_that_fails_with_text_is_retried_by_code_the_text_kept_nowhere() {
        local(async {
            let fixture = Fixture::new();
            let paging = Observed::new(&fixture, page(json!({ "note": "literal-arg" })));
            let server = McpServer::default();
            let calls = server.calls.clone();
            let settings = server.answering(move || match calls.borrow().len() {
                1 => Box::pin(async { Err(hook_tool_not_sent()) }),
                2 => Box::pin(async { Err(OrreryError::plain(format!("server said {CANARY}"))) }),
                _ => answered(false),
            });
            let daemon = paging.deliver(Some(settings), None).await;
            eventually(async || end(&daemon.journaled().await[0]).0 == "succeeded").await;
            daemon.dispatcher.settled().await;
            let ends = [
                (1, EffectState::Failed, Some("connect")),
                (2, EffectState::Uncertain, Some("connection-lost")),
                (3, EffectState::Success, None),
            ];
            assert_eq!(paging.effect_ends().await, ends);
            let reported = format!("{:?}{:?}", paging.ran.borrow(), daemon.problems.borrow());
            for text in [paging.stored(), reported] {
                assert!(!text.contains(CANARY));
                // Arguments are kept by digest and size only.
                assert!(!text.contains("literal-arg"));
            }
        });
    }

    #[test]
    fn a_server_that_no_hook_may_start_is_refused_with_nothing_called_or_intended() {
        local(async {
            let fixture = Fixture::new();
            let paging = Observed::new(&fixture, page(json!({})));
            let server = McpServer::default();
            let unfit = HookMcpSettings {
                grant: server.granting(|_| HookToolGrant::Refused),
                ..server.settings()
            };
            let daemon = paging.deliver(Some(unfit), None).await;
            assert_eq!(server.count(), 0);
            assert_eq!(end(&daemon.journaled().await[0]), ("failed", Some("refused"), 1));
            assert_eq!(paging.effect_ends().await, []);
        });
    }

    #[test]
    fn a_grant_whose_grounds_changed_calls_nothing_and_is_decided_afresh_by_the_next_attempt() {
        local(async {
            let fixture = Fixture::new();
            let paging = Observed::new(&fixture, page(json!({})));
            let server = McpServer::default();
            let asked = server.uses.clone();
            let changing = HookMcpSettings {
                grant: server.granting(move |_| {
                    let first = asked.borrow().is_empty();
                    given(if first {
                        HookGrantStands::Stale
                    } else {
                        HookGrantStands::Yes
                    })
                }),
                ..server.settings()
            };
            let daemon = paging.deliver(Some(changing), None).await;
            eventually(async || end(&daemon.journaled().await[0]) == ("succeeded", None, 2)).await;
            assert_eq!((server.uses.borrow().len(), server.count()), (2, 1));
            let ends = [
                (1, EffectState::Failed, Some("connect")),
                (2, EffectState::Success, None),
            ];
            assert_eq!(paging.effect_ends().await, ends);
        });
    }

    #[test]
    fn what_ends_while_the_server_starts_is_found_by_the_transports_own_last_check() {
        local(async {
            for by_trust in [true, false] {
                let fixture = Fixture::new();
                let paging = Observed::new(&fixture, page(json!({})));
                let server = McpServer::default();
                let stands = Rc::new(Cell::new(HookGrantStands::Yes));
                let held = stands.clone();
                let calls = server.calls.clone();
                let (grants, hook) = (paging.grants.clone(), paging.hook.clone());
                let starting = HookMcpSettings {
                    grant: server.granting(move |_| {
                        let stands = held.clone();
                        HookToolGrant::Granted(HookGrantHeld {
                            still: Rc::new(move || stands.get()),
                            prepared: Rc::new(()),
                        })
                    }),
                    call: Rc::new(move |call| {
                        if by_trust {
                            grants.revoke(&hook);
                        } else {
                            stands.set(HookGrantStands::No);
                        }
                        let confirmed = (call.confirm)();
                        calls.borrow_mut().push(call);
                        Box::pin(async move {
                            assert!(!confirmed);
                            Err(hook_tool_not_sent())
                        })
                    }),
                };
                let daemon = paging.deliver(Some(starting), None).await;
                let code = Some(if by_trust { "untrusted" } else { "server-not-granted" });
                // Final, and known to have reached nobody: neither `connect` nor `uncertain`.
                assert_eq!(end(&daemon.journaled().await[0]), ("failed", code, 1));
                assert_eq!(paging.effect_ends().await, [(1, EffectState::Failed, code)]);
                assert_eq!(server.count(), 1);
            }
        });
    }

    #[test]
    fn an_answer_over_the_bound_is_a_failure_whoever_measured_it() {
        local(async {
            let long = json!([{ "type": "text", "text": "x".repeat(HOOK_LIMITS.response_bytes) }]);
            for (content, over_bound) in [(json!([]), true), (long, false)] {
                let fixture = Fixture::new();
                let paging = Observed::new(&fixture, page(json!({})));
                let server = McpServer::default().answering(move || {
                    let content = content.clone();
                    Box::pin(async move {
                        Ok(HookMcpAnswer {
                            is_error: false,
                            content,
                            over_bound,
                        })
                    })
                });
                let daemon = paging.deliver(Some(server), None).await;
                let delivery = &daemon.journaled().await[0];
                assert_eq!(
                    (end(delivery).0, end(delivery).1),
                    ("failed", Some("response-over-bound"))
                );
            }
        });
    }

    #[test]
    fn a_restart_between_the_call_and_its_outcome_calls_once_more_under_the_same_delivery_id() {
        local(async {
            let fixture = Fixture::new();
            let paging = Observed::new(&fixture, page(json!({ "delivery": { "field": "deliveryId" } })));
            let hanging = McpServer::default();
            let never = hanging.answering(|| Box::pin(std::future::pending()));
            let a = paging.boot("boot-1", Some(never), None).await;
            a.abandon(Event::RunStarted);
            until(|| hanging.count() == 1).await;
            assert_eq!(paging.effect_ends().await, [(1, EffectState::Pending, None)]);

            let answering = McpServer::default();
            let b = paging.restart("boot-2", answering.settings()).await;
            assert_eq!(answering.count(), 1);
            {
                let (first, second) = (hanging.calls.borrow(), answering.calls.borrow());
                assert_eq!(first[0].delivery_id, second[0].delivery_id);
                assert_eq!(first[0].arguments, second[0].arguments);
            }
            let delivery = &b.journaled().await[0];
            assert_eq!(end(delivery), ("succeeded", None, 2));
            assert_eq!(delivery.redeliveries, 1);
            let ends = [
                (1, EffectState::Uncertain, Some("interrupted")),
                (2, EffectState::Success, None),
            ];
            assert_eq!(paging.effect_ends().await, ends);

            let again = McpServer::default();
            paging.restart("boot-3", again.settings()).await;
            assert_eq!(again.count(), 0);
        });
    }
}

mod at_a_gate_a_tool_hook_only_tightens {
    use super::*;

    fn run_scope(step: bool) -> HookEnvelopeScope {
        HookEnvelopeScope {
            run: HookEnvelopeRun {
                id: RUN.to_owned(),
                root_run_id: RUN.to_owned(),
                workflow_id: "flow".to_owned(),
                workflow_version: "1".to_owned(),
            },
            step: step.then(|| HookEnvelopeStep::new(STEP.to_owned(), "build".to_owned(), "agent".to_owned(), 1)),
            secrets: HookEnvelopeRedaction::new(|value| value),
        }
    }

    fn admit() -> RawLifecycleEvent {
        let payload = object(json!({ "inputNames": [], "origin": "local" }));
        gate_event(
            Event::RunAdmit,
            "2026-12-11T00:00:00.000Z",
            LifecycleEventIds::run(RUN),
            payload,
        )
    }

    fn step_pre() -> RawLifecycleEvent {
        let payload = object(json!({ "inputArtifactIds": [] }));
        let ids = LifecycleEventIds::step(RUN, STEP);
        gate_event(Event::StepPre, "2026-12-11T00:00:00.000Z", ids, payload)
    }

    fn setup(
        fixture: &Fixture,
        hook: &DeclaredHook,
        mcp: Option<HookMcpSettings>,
        orrery: Option<HookOrrerySettings>,
    ) -> HookSetup {
        HookSetup {
            mcp,
            orrery,
            ..fixture.setup(Grants::of(std::slice::from_ref(hook)))
        }
    }

    /// What `definition` decides at `event`, from `current`.
    async fn decide(
        definition: Json,
        event: RawLifecycleEvent,
        current: Decision,
        mcp: Option<HookMcpSettings>,
        orrery: Option<HookOrrerySettings>,
    ) -> Decision {
        let fixture = Fixture::new();
        let hook = hook("g", definition);
        let scope = HookGateScope {
            hooks: vec![hook.clone()],
            variables: fixture.variables(),
            run: Some(run_scope(event.name == Event::StepPre)),
            allowed_urls: None,
        };
        let scope: HookGateScopes = Rc::new(move |_| {
            let scope = scope.clone();
            Box::pin(async move { Ok(Some(scope)) })
        });
        let roots: HookWritableRoots = Rc::new(|_| Box::pin(async { Ok(Vec::new()) }));
        let options = HookGatesOptions::new(setup(&fixture, &hook, mcp, orrery), scope, roots);
        let gates = HookGates::new(options, &HOOK_ADMISSION_GATES).unwrap();
        gates.decide(event, current, None).await.unwrap().decision
    }

    fn page() -> Json {
        json!({ "event": "run.admit", "mcp": { "server": "pager", "tool": "page" } })
    }

    #[test]
    fn a_call_that_succeeded_is_no_objection_and_never_loosens_a_stricter_decision() {
        local(async {
            for current in [Decision::Continue, Decision::Block] {
                let server = McpServer::default().settings();
                let decision = decide(page(), admit(), current, Some(server), None).await;
                assert_eq!(decision, current);
            }
        });
    }

    #[test]
    fn anything_else_is_the_failure_decision() {
        local(async {
            let server = McpServer::default();
            let ungranted = HookMcpSettings {
                grant: server.granting(|_| HookToolGrant::NotGranted),
                ..server.settings()
            };
            let from = Decision::Continue;
            assert_eq!(
                decide(page(), admit(), from, Some(ungranted), None).await,
                Decision::Block
            );
            assert_eq!(decide(page(), admit(), from, None, None).await, Decision::Block);
            let erring = || Some(McpServer::default().answering(|| answered(true)));
            assert_eq!(decide(page(), admit(), from, erring(), None).await, Decision::Block);
            let mut lenient = page();
            lenient["onFailure"] = json!("continue");
            assert_eq!(decide(lenient, admit(), from, erring(), None).await, Decision::Continue);
        });
    }

    #[test]
    fn an_orrery_hook_at_step_pre_cancels_its_own_run_and_at_run_admit_has_none() {
        local(async {
            let from = Decision::Continue;
            let executor = Executor::default();
            let cancel = json!({ "event": "step.pre", "orrery": { "tool": "cancel_run" } });
            let decision = decide(cancel, step_pre(), from, None, Some(executor.settings())).await;
            assert_eq!(decision, Decision::Continue);
            {
                let made = executor.made.borrow();
                assert_eq!(made.len(), 1);
                assert_eq!(made[0].run_id.as_deref(), Some(RUN));
                assert_eq!(
                    (made[0].principal_id.as_str(), made[0].via.hook.as_str()),
                    ("alice", "daemon/g")
                );
            }
            // A read at run.admit acts on no run: its runId is never the run being admitted.
            let reading = Executor::default();
            let list = json!({ "event": "run.admit", "orrery": { "tool": "list_runs" } });
            let decision = decide(list, admit(), from, None, Some(reading.settings())).await;
            assert_eq!(decision, Decision::Continue);
            assert_eq!(reading.made.borrow()[0].run_id, None);
        });
    }

    #[test]
    fn at_tool_pre_success_is_continue_a_failure_is_the_fixed_deny_and_the_record_keeps_codes_only() {
        local(async {
            let fixture = Fixture::new();
            let hook = hook(
                "t",
                json!({ "event": "tool.pre", "mcp": { "server": "pager", "tool": "page" } }),
            );
            let ran: Rc<RefCell<Vec<Json>>> = Rc::default();
            let tool_pre = async |server: HookMcpSettings| {
                let recorded = ran.clone();
                let gate = HookToolGate::new(HookToolGateOptions {
                    setup: setup(&fixture, &hook, Some(server), None),
                    hooks: vec![hook.clone()],
                    variables: fixture.variables(),
                    context: Rc::new(|| Some(run_scope(true))),
                    writable_roots: Rc::new(|| Box::pin(async { Ok(Vec::new()) })),
                    agent_host: None,
                    allowed_urls: None,
                    clock: None,
                    ran: Rc::new(move |_, payload| {
                        recorded.borrow_mut().push(to_value(&payload));
                        Box::pin(async { Ok(()) })
                    }),
                });
                let query = ToolPreQuery {
                    call: ToolHookCall {
                        tool_call_id: Some("tc_1".to_owned()),
                        tool: "Bash".to_owned(),
                        kind: "execute".to_owned(),
                        title: "psql".to_owned(),
                        paths: Vec::new(),
                        basis: PermissionBasis::Default,
                    },
                    decision: ToolPreDecision::Allow,
                };
                let answer = gate.unwrap().tool_pre(query, AbortSignal::never()).await.unwrap();
                answer.decision
            };
            let server = McpServer::default();
            assert_eq!(tool_pre(server.settings()).await, ToolHookDecision::Continue);
            let erring = server.answering(|| answered(true));
            assert_eq!(tool_pre(erring).await, ToolHookDecision::Deny);
            let ran = Json::Array(ran.take());
            assert_eq!((&ran[0]["handler"], &ran[0]["outcome"]), (&json!("mcp"), &json!("ok")));
            assert_eq!(ran[0]["decision"], "continue");
            assert_eq!(
                (&ran[1]["outcome"], &ran[1]["decision"]),
                (&json!("failed"), &json!("deny"))
            );
            assert_eq!(ran[1]["reasonCode"], "tool-error");
            assert!(!stringify(&ran).contains(CANARY));
        });
    }
}
