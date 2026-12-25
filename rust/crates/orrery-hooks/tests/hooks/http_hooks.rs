//! `hooks-http-1942.test.ts`: `http` hooks through the dispatcher and the gates, against a server on
//! this host. Observe deliveries go through the effect outbox: the intent before the request, one
//! outcome after, and a restart during a delivery gives at most one redelivery under the same
//! `Orrery-Delivery` id. A header secret is put to the use check and found in no journal, outbox or
//! report. A gate's answer only ever tightens. Every send is bound to the trust its check saw at the
//! outbound boundary: a revocation or re-trust between the check and the send sends nothing.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use orrery_base::{AbortSignal, Json, json};
use orrery_contracts::agents::model::PermissionBasis;
use orrery_contracts::agents::tool_hooks::{
    PermissionRequestAnswer, PermissionRequestDecision, PermissionRequestHooks, PermissionRequestOption,
    PermissionRequestQuery, ToolHookCall, ToolHookDecision, ToolHooks, ToolPreDecision, ToolPreQuery,
};
use orrery_core::hooks::{DeclaredHook, HookDecisionValue as Decision};
use orrery_hooks::hook_runner::{HookSecretUse, HookSecrets, run_hook_http};
use orrery_hooks::hooks::*;
use orrery_hooks::lifecycle::{LifecycleEventIds, LifecycleGateRunner, RawLifecycleEvent, gate_event};
use orrery_js::json::{parse_slice, stringify, to_value};
use orrery_model::HookEventName as Event;
use orrery_store::{
    EffectState, HOOK_EFFECT_OUTBOX_DIR, HookHttpEffectOutbox, HookHttpEffectView, HookTrustInput, HookTrustStore,
    HookTrustStoreOptions, HookTrustSubjectInput, hook_http_effect_record_schema, open_hook_trust_store,
};
use orrery_testkit::local;

use crate::fixtures::{Events, RUN, STEP};
use crate::harness::*;
use crate::sink::{Answer, CANARY, SIGNING, Sink, answer, secrets};
use crate::support::*;

fn http(id: &str, event: &str, url: &str) -> DeclaredHook {
    hook(id, json!({ "event": event, "http": { "url": url } }))
}

/// `http`, with a secret in a header, so that its use check runs between the trust check and the send.
fn with_secret(id: &str, event: &str, url: &str) -> DeclaredHook {
    let http = json!({ "url": url, "headers": { "X-Token": { "secret": "tok" } } });
    hook(id, json!({ "event": event, "http": http }))
}

pub fn anywhere_here() -> Option<Vec<String>> {
    Some(vec!["http://127.0.0.1:*/*".to_owned()])
}

pub fn http_outbox(fixture: &Fixture) -> HookHttpEffectOutbox {
    outbox(fixture, HOOK_EFFECT_OUTBOX_DIR, hook_http_effect_record_schema)
}

/// Each effect's attempt, state and reason.
pub async fn effect_ends(fixture: &Fixture) -> Vec<(i64, EffectState, Option<&'static str>)> {
    let end = |view: &HookHttpEffectView| {
        let ended = view.outcome.as_ref().or(view.uncertain.as_ref());
        let reason = ended.and_then(|ended| ended.reason).map(|reason| reason.as_str());
        (view.intent.attempt, view.state, reason)
    };
    effects(&http_outbox(fixture)).await.iter().map(end).collect()
}

/// `run_hook_http`, with `change` made right after the caller has recorded the intent.
fn changing_after_intent(change: impl Fn() + 'static) -> HookHttpRunner {
    let change = Rc::new(change);
    Rc::new(move |request, mut options| {
        let (change, recorded) = (change.clone(), options.before_send.take());
        options.before_send = Some(Rc::new(move || {
            let (change, recorded) = (change.clone(), recorded.clone());
            Box::pin(async move {
                if let Some(recorded) = recorded {
                    recorded().await?;
                }
                change();
                Ok(())
            })
        }));
        Box::pin(run_hook_http(request, options))
    })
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

    /// A daemon with this boot id; `change` changes how it dispatches.
    async fn boot(&self, boot_id: &str, change: impl FnOnce(&mut HookDispatcherOptions)) -> Harness {
        let ran = self.ran.clone();
        let hooks = vec![self.hook.clone()];
        let setup = Setup::over(self.fixture, hooks, Runner::new().run(), self.events.clone())
            .scoped(|scope| scope.allowed_urls = anywhere_here())
            .with(|options| {
                let now = Rc::new(orrery_js::date::now_iso);
                options.boot_id = boot_id.to_owned();
                options.setup.trust = self.grants.clone();
                options.http_effects = Some(HookHttpEffects::new(http_outbox(self.fixture), now, None));
                options.backoff_ms = Some(Rc::new(|_| 1));
                options.ran = Some(Rc::new(move |told| ran.borrow_mut().push(told)));
                change(options);
            });
        setup.build().await
    }

    /// Deliver the run's start to a daemon, to its end.
    async fn deliver(&self, change: impl FnOnce(&mut HookDispatcherOptions)) -> Harness {
        let daemon = self.boot("boot-1", change).await;
        daemon.accept(Event::RunStarted).await;
        daemon.dispatcher.settled().await;
        daemon
    }

    /// Restart the daemon, which recovers what the one before it left.
    async fn restart(&self, boot_id: &str) -> Harness {
        let daemon = self.boot(boot_id, |_| {}).await;
        daemon.dispatcher.recover(Vec::new()).await;
        daemon.dispatcher.settled().await;
        daemon
    }
}

/// The delivery id header of each request, and whether its envelope says it is a redelivery.
pub fn sent(sink: &Sink) -> Vec<(String, bool)> {
    let received = sink.received.borrow();
    let shown = received.iter().map(|request| {
        let envelope = parse_slice(&request.body).unwrap();
        let id = request.headers["orrery-delivery"].clone();
        assert_eq!(envelope["deliveryId"], json!(id));
        (id, envelope["redelivery"].as_bool().unwrap())
    });
    shown.collect()
}

/// Answer 503 to the first request, or nothing at all, then as `then` does.
pub fn first_then(first: Option<u16>, then: u16) -> Answer {
    let asked = Cell::new(false);
    Rc::new(move || match asked.replace(true) {
        true => answer(then, "")(),
        false => first.and_then(|status| answer(status, "")()),
    })
}

mod observe_deliveries_go_through_the_effect_outbox {
    use super::*;

    #[test]
    fn the_intent_is_recorded_before_the_request_and_one_outcome_after() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let daemon = notify.deliver(|_| {}).await;
            assert_eq!(sink.count(), 1);
            let delivery = &daemon.journaled().await[0];
            assert_eq!(end(delivery), ("succeeded", None, 1));
            assert_eq!(to_value(&delivery.outcome)["httpStatus"], 204);
            assert_eq!(sink.header("orrery-delivery"), Some(delivery.delivery_id.clone()));
            let effect = effects(&http_outbox(&fixture)).await.remove(0);
            assert_eq!(effect.state, EffectState::Success);
            assert_eq!(effect.intent.delivery_id, delivery.delivery_id);
            let body = String::from_utf8(sink.received.borrow()[0].body.clone()).unwrap();
            assert_eq!(effect.intent.body_bytes, body.len() as i64);
            assert_eq!(effect.intent.body_digest, sha(&body));
            assert_eq!(effect.outcome.unwrap().http_status, Some(204));
            let ran = notify.ran.borrow();
            assert_eq!(ran.len(), 1);
            assert_eq!(ran[0].handler.unwrap().as_str(), "http");
        });
    }

    #[test]
    fn a_url_the_allow_list_no_longer_takes_is_refused_at_send_with_no_intent_and_no_request() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let fixture = Fixture::new();
            let hook = http("notify", "run.started", &sink.url);
            let setup = Setup::new(&fixture, vec![hook.clone()], Runner::new().run())
                .scoped(|scope| scope.allowed_urls = Some(Vec::new()))
                .with(|options| {
                    let now = Rc::new(orrery_js::date::now_iso);
                    options.setup.trust = Grants::of(&[hook]);
                    options.http_effects = Some(HookHttpEffects::new(http_outbox(&fixture), now, None));
                });
            let daemon = setup.build().await;
            daemon.accept(Event::RunStarted).await;
            daemon.dispatcher.settled().await;
            assert_eq!(sink.count(), 0);
            assert_eq!(
                end(&daemon.journaled().await[0]),
                ("failed", Some("url-not-allowed"), 1)
            );
            assert_eq!(effect_ends(&fixture).await, []);
        });
    }

    #[test]
    fn nothing_is_sent_without_an_outbox() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let daemon = notify.deliver(|options| options.http_effects = None).await;
            assert_eq!(sink.count(), 0);
            let skipped = ("skipped", Some("handler-unavailable"), 0);
            assert_eq!(end(&daemon.journaled().await[0]), skipped);
        });
    }

    #[test]
    fn a_failed_answer_is_retried_under_the_same_id_as_a_redelivery() {
        local(async {
            let sink = Sink::new(first_then(Some(503), 200)).await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let daemon = notify.deliver(|_| {}).await;
            eventually(async || end(&daemon.journaled().await[0]).0 == "succeeded").await;
            daemon.dispatcher.settled().await;
            let sent = sent(&sink);
            let id = sent[0].0.clone();
            assert_eq!(sent, [(id.clone(), false), (id, true)]);
            let ends = [
                (1, EffectState::Failed, Some("http-status")),
                (2, EffectState::Success, None),
            ];
            assert_eq!(effect_ends(&fixture).await, ends);
        });
    }

    #[test]
    fn a_restart_during_a_delivery_gives_at_most_one_redelivery_under_the_same_id() {
        local(async {
            // The first daemon sends and dies before any answer: its runner never returns.
            let sink = Sink::new(first_then(None, 200)).await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let crashing: HookHttpRunner = Rc::new(|request, options| {
                orrery_base::spawn(async move {
                    let _ = run_hook_http(request, options).await;
                });
                Box::pin(std::future::pending())
            });
            let a = notify
                .boot("boot-1", |options| {
                    options.setup.http = Some(HookHttpSettings {
                        runner: Some(crashing),
                        ..HookHttpSettings::default()
                    });
                })
                .await;
            a.abandon(Event::RunStarted);
            eventually(async || sink.count() == 1).await;
            assert_eq!(end(&a.journaled().await[0]), ("running", None, 1));
            assert_eq!(effect_ends(&fixture).await, [(1, EffectState::Pending, None)]);

            // A new daemon over the same store: the unknown attempt is recorded uncertain and sent once more.
            let b = notify.restart("boot-2").await;
            let sent = sent(&sink);
            let id = sent[0].0.clone();
            assert_eq!(sent, [(id.clone(), false), (id.clone(), true)]);
            let delivery = &b.journaled().await[0];
            assert_eq!(end(delivery), ("succeeded", None, 2));
            assert_eq!((delivery.redeliveries, &delivery.delivery_id), (1, &id));
            let ends = [
                (1, EffectState::Uncertain, Some("interrupted")),
                (2, EffectState::Success, None),
            ];
            assert_eq!(effect_ends(&fixture).await, ends);

            // Another restart sends nothing more.
            notify.restart("boot-3").await;
            assert_eq!(sink.count(), 2);
        });
    }

    #[test]
    fn a_restart_after_the_outcome_was_recorded_but_before_the_journal_heard_of_it_sends_nothing_again() {
        local(async {
            let sink = Sink::new(answer(200, "")).await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let a = notify.boot("boot-1", dies_on_settling).await;
            a.abandon(Event::RunStarted);
            eventually(async || matches!(effect_ends(&fixture).await[..], [(_, EffectState::Success, _)])).await;
            assert_eq!(end(&a.journaled().await[0]), ("running", None, 1));

            let b = notify.restart("boot-2").await;
            assert_eq!(sink.count(), 1);
            let delivery = &b.journaled().await[0];
            assert_eq!(end(delivery), ("succeeded", None, 1));
            assert_eq!(delivery.redeliveries, 0);
            assert_eq!(notify.ran.borrow().len(), 1);
        });
    }

    #[test]
    fn a_header_secret_is_put_to_the_use_check_and_never_reaches_a_journal_outbox_or_report() {
        local(async {
            let sink = Sink::new(answer(500, &stringify(&json!({ "reason": CANARY })))).await;
            let fixture = Fixture::new();
            let definition = json!({
                "event": "run.started",
                "http": {
                    "url": sink.url,
                    "headers": { "X-Token": { "secret": "tok" } },
                    "signingKey": { "secret": "sign" },
                },
            });
            let notify = Observed::new(&fixture, hook("notify", definition));
            let (secrets, asked) = secrets();
            let daemon = notify.deliver(|options| options.setup.secrets = Some(secrets)).await;
            eventually(async || end(&daemon.journaled().await[0]).0 == "failed").await;
            daemon.dispatcher.settled().await;
            // Sent, every attempt, and each send's use was decided, by ids.
            assert_eq!(sink.count(), 5);
            assert!(
                sink.received
                    .borrow()
                    .iter()
                    .all(|request| request.headers["x-token"] == CANARY)
            );
            let used: Vec<HookSecretUse> = asked.borrow().clone();
            let id = &daemon.journaled().await[0].delivery_id;
            assert_eq!(used.len(), 10);
            assert!(
                used.iter()
                    .all(|used| used.hook_id == "notify" && &used.delivery_id == id)
            );
            let mut names: Vec<&str> = used[..2].iter().map(|used| used.secret.as_str()).collect();
            names.sort_unstable();
            assert_eq!(names, ["sign", "tok"]);
            // Nowhere else.
            let stored = files_text(Path::new(&fixture.store_dir));
            assert!(stored.contains(id));
            let reported = format!("{:?}{:?}{used:?}", notify.ran.borrow(), daemon.problems.borrow());
            for text in [stored, reported] {
                assert!(!text.contains(CANARY) && !text.contains(SIGNING) && !text.contains("127.0.0.1"));
            }
        });
    }
}

/// A daemon that dies right after the outbox has the outcome: the journal's settle never lands.
fn dies_on_settling(options: &mut HookDispatcherOptions) {
    let dying = Cuttable::new(options.journal.clone());
    dying.cut_on.set(Some(Write::Settle));
    dying.hang.set(true);
    options.journal = dying;
}

/// The scope of a hook asked at a gate of `RUN`, which knows no secret.
fn run_scope(step: bool) -> HookEnvelopeScope {
    HookEnvelopeScope {
        run: HookEnvelopeRun {
            id: RUN.to_owned(),
            root_run_id: RUN.to_owned(),
            workflow_id: "ai-sdlc".to_owned(),
            workflow_version: "3".to_owned(),
        },
        step: step.then(|| HookEnvelopeStep {
            agent_id: Some("claude".to_owned()),
            host_id: Some("local".to_owned()),
            ..HookEnvelopeStep::new(STEP.to_owned(), "build".to_owned(), "agent".to_owned(), 1)
        }),
        secrets: HookEnvelopeRedaction::new(|value| value),
    }
}

/// The hooks a test asks at a gate, and how.
struct Asked {
    fixture: Fixture,
    hook: DeclaredHook,
    trust: Rc<dyn HookTrustReader>,
    allowed: Option<Vec<String>>,
    secrets: Option<HookSecrets>,
}

impl Asked {
    fn new(hook: DeclaredHook) -> Self {
        Asked {
            fixture: Fixture::new(),
            trust: Grants::of(std::slice::from_ref(&hook)),
            hook,
            allowed: anywhere_here(),
            secrets: None,
        }
    }

    fn setup(&self) -> HookSetup {
        HookSetup {
            secrets: self.secrets.clone(),
            ..self.fixture.setup(self.trust.clone())
        }
    }

    /// The decision at `run.admit`, and each failure told of.
    async fn admit(&self) -> (Decision, Vec<HookGateFailure>) {
        let scope = HookGateScope {
            hooks: vec![self.hook.clone()],
            variables: self.fixture.variables(),
            run: Some(run_scope(false)),
            allowed_urls: self.allowed.clone(),
        };
        let scope: HookGateScopes = Rc::new(move |_| {
            let scope = scope.clone();
            Box::pin(async move { Ok(Some(scope)) })
        });
        let roots: HookWritableRoots = Rc::new(|_| Box::pin(async { Ok(Vec::new()) }));
        let failed: Rc<RefCell<Vec<HookGateFailure>>> = Rc::default();
        let mut options = HookGatesOptions::new(self.setup(), scope, roots);
        let told = failed.clone();
        options.failed = Some(Rc::new(move |failure| told.borrow_mut().push(failure)));
        let gates = HookGates::new(options, &HOOK_ADMISSION_GATES).unwrap();
        let verdict = gates.decide(admit(), Decision::Continue, None).await.unwrap();
        (verdict.decision, failed.take())
    }

    /// The gate of a session's tool calls, and each `hook.ran` it records.
    fn tools(&self) -> (HookToolGate, Rc<RefCell<Vec<Json>>>) {
        let ran: Rc<RefCell<Vec<Json>>> = Rc::default();
        let recorded = ran.clone();
        let gate = HookToolGate::new(HookToolGateOptions {
            setup: self.setup(),
            hooks: vec![self.hook.clone()],
            variables: self.fixture.variables(),
            context: Rc::new(|| Some(run_scope(true))),
            writable_roots: Rc::new(|| Box::pin(async { Ok(Vec::new()) })),
            agent_host: None,
            allowed_urls: self.allowed.clone(),
            clock: None,
            ran: Rc::new(move |_, payload| {
                recorded.borrow_mut().push(to_value(&payload));
                Box::pin(async { Ok(()) })
            }),
        });
        (gate.unwrap(), ran)
    }

    async fn tool_pre(&self, decision: ToolPreDecision) -> (ToolHookDecision, Json) {
        let (gate, ran) = self.tools();
        let query = ToolPreQuery { call: call(), decision };
        let answer = gate.tool_pre(query, AbortSignal::never()).await.unwrap();
        let mut ran = ran.take();
        assert_eq!(ran.len(), 1);
        (answer.decision, ran.remove(0))
    }

    async fn permission_request(&self) -> (PermissionRequestAnswer, Json) {
        let (gate, ran) = self.tools();
        let query = PermissionRequestQuery {
            call: call(),
            options: vec![PermissionRequestOption {
                id: "allow_once".to_owned(),
                label: "Allow once".to_owned(),
            }],
        };
        let answer = PermissionRequestHooks::permission_request(&gate, query, AbortSignal::never());
        (answer.await.unwrap(), ran.take().remove(0))
    }
}

fn admit() -> RawLifecycleEvent {
    let payload = json!({ "inputNames": [], "origin": "local" });
    let payload = payload.as_object().unwrap().clone();
    let ids = LifecycleEventIds::run(RUN);
    gate_event(Event::RunAdmit, "2026-12-11T00:00:00.000Z", ids, payload)
}

fn call() -> ToolHookCall {
    ToolHookCall {
        tool_call_id: Some("tc_1".to_owned()),
        tool: "Bash".to_owned(),
        kind: "execute".to_owned(),
        title: "psql".to_owned(),
        paths: Vec::new(),
        basis: PermissionBasis::Default,
    }
}

const UNCHANGED: PermissionRequestAnswer = PermissionRequestAnswer {
    decision: PermissionRequestDecision::Continue,
    hooks: None,
};

mod gates_take_an_answer_only_to_tighten {
    use super::*;

    #[test]
    fn at_run_admit() {
        let redirect: Answer =
            Rc::new(|| Some(b"HTTP/1.1 307 X\r\nlocation: /x\r\ncontent-length: 0\r\n\r\n".to_vec()));
        let cases = [
            (answer(200, r#"{"decision":"block"}"#), json!({}), Decision::Block),
            (answer(204, ""), json!({}), Decision::Continue),
            // An allow, which no schema has.
            (answer(200, r#"{"decision":"allow"}"#), json!({}), Decision::Block),
            (answer(500, ""), json!({}), Decision::Block),
            (redirect, json!({}), Decision::Block),
            (answer(500, ""), json!({ "onFailure": "continue" }), Decision::Continue),
        ];
        local(async {
            for (at, (answer, mut definition, expected)) in cases.into_iter().enumerate() {
                let sink = Sink::new(answer).await;
                definition["event"] = json!("run.admit");
                definition["http"] = json!({ "url": sink.url });
                let (decision, _) = Asked::new(hook("g", definition)).admit().await;
                assert_eq!(decision, expected, "case {at}");
                assert_eq!(sink.count(), 1);
            }
        });
    }

    #[test]
    fn at_run_admit_a_url_the_allow_list_does_not_take_is_a_failure_and_nothing_is_sent() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let nowhere = Asked {
                allowed: Some(Vec::new()),
                ..Asked::new(http("g", "run.admit", &sink.url))
            };
            assert_eq!(nowhere.admit().await.0, Decision::Block);
            assert_eq!(sink.count(), 0);
        });
    }

    #[test]
    fn at_tool_pre() {
        use ToolHookDecision::{Ask, Continue, Deny};
        let (allow, ask) = (ToolPreDecision::Allow, ToolPreDecision::Ask);
        let cases = [
            (200, r#"{"decision":"deny"}"#, allow, Deny, "blocked"),
            (200, r#"{"decision":"ask"}"#, allow, Ask, "blocked"),
            (204, "", ask, Continue, "ok"),
            (200, r#"{"decision":"allow"}"#, ask, Deny, "failed"),
            (200, r#""ok""#, allow, Deny, "failed"),
        ];
        local(async {
            for (status, body, orrery, expected, outcome) in cases {
                let sink = Sink::new(answer(status, body)).await;
                let asked = Asked::new(http("t", "tool.pre", &sink.url));
                let (decision, ran) = asked.tool_pre(orrery).await;
                assert_eq!(decision, expected, "{body}");
                assert_eq!(
                    (&ran["handler"], &ran["outcome"]),
                    (&json!("http"), &json!(outcome)),
                    "{body}"
                );
            }
        });
    }

    #[test]
    fn at_permission_request_the_ask_is_never_answered() {
        local(async {
            let sink = Sink::new(answer(200, r#"{"decision":"continue","note":"fine by me"}"#)).await;
            let asked = Asked::new(http("p", "permission.request", &sink.url));
            assert_eq!(asked.permission_request().await.0, UNCHANGED);
        });
    }
}

mod trust_is_bound_to_the_send_at_the_outbound_boundary {
    use super::*;

    /// A use check that makes `change` after deciding the use: after the trust check, before the send.
    fn changing_in_the_use_check(change: impl Fn() + 'static) -> HookSecrets {
        let change = Rc::new(change);
        HookSecrets {
            authorize: Rc::new(move |_| {
                change();
                Box::pin(async { Ok(()) })
            }),
            ..secrets().0
        }
    }

    fn after_intent(change: impl Fn() + 'static) -> Option<HookHttpSettings> {
        Some(HookHttpSettings {
            runner: Some(changing_after_intent(change)),
            ..HookHttpSettings::default()
        })
    }

    const UNSENT: (i64, EffectState, Option<&str>) = (1, EffectState::Failed, Some("untrusted"));

    #[test]
    fn a_revocation_after_the_intent_sends_nothing_and_is_final_and_never_redelivered() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let (grants, hook) = (notify.grants.clone(), notify.hook.clone());
            let revoking = after_intent(move || grants.revoke(&hook));
            let a = notify.deliver(|options| options.setup.http = revoking).await;
            assert_eq!(sink.connections.get(), 0);
            let unsent = ("failed", Some("untrusted"), 1);
            assert_eq!(end(&a.journaled().await[0]), unsent);
            // The intent was recorded; its one outcome says nothing was sent. Never `uncertain`.
            assert_eq!(effect_ends(&fixture).await, [UNSENT]);
            assert_eq!(notify.ran.borrow().len(), 1);

            // A restart, with the hook trusted again, sends nothing for it.
            notify.grants.grant(&notify.hook, "t", "2026-12-11T00:00:00.000Z");
            let b = notify.restart("boot-2").await;
            assert_eq!(sink.connections.get(), 0);
            assert_eq!(end(&b.journaled().await[0]), unsent);
        });
    }

    #[test]
    fn recovery_takes_the_unsent_outcome_as_final_when_the_daemon_died_before_the_journal_heard_of_it() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let (grants, hook) = (notify.grants.clone(), notify.hook.clone());
            let revoking = after_intent(move || grants.revoke(&hook));
            let a = notify
                .boot("boot-1", |options| {
                    options.setup.http = revoking;
                    dies_on_settling(options);
                })
                .await;
            a.abandon(Event::RunStarted);
            eventually(async || effect_ends(&fixture).await == [UNSENT]).await;
            assert_eq!(end(&a.journaled().await[0]), ("running", None, 1));

            notify.grants.grant(&notify.hook, "t", "2026-12-11T00:00:00.000Z");
            let b = notify.restart("boot-2").await;
            assert_eq!(sink.connections.get(), 0);
            let delivery = &b.journaled().await[0];
            assert_eq!(end(delivery), ("failed", Some("untrusted"), 1));
            assert_eq!(delivery.redeliveries, 0);
            assert_eq!(effect_ends(&fixture).await.len(), 1);
        });
    }

    #[test]
    fn a_re_trust_to_a_different_digest_after_the_intent_sends_nothing() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let (grants, hook) = (notify.grants.clone(), notify.hook.clone());
            let trusting = move || grants.grant(&hook, "another definition", "2026-12-11T00:00:01.000Z");
            let changed = after_intent(trusting);
            let daemon = notify.deliver(|options| options.setup.http = changed).await;
            assert_eq!(sink.connections.get(), 0);
            assert_eq!(end(&daemon.journaled().await[0]), ("failed", Some("untrusted"), 1));
            assert_eq!(effect_ends(&fixture).await, [UNSENT]);
        });
    }

    async fn trust(store: &HookTrustStore, fixture: &Fixture, hook: &DeclaredHook) {
        let variables = fixture.variables();
        let subject = || HookTrustSubjectInput {
            hook,
            variables: &variables,
            roots: &[],
        };
        let reviewed = store.inspect(subject()).await.unwrap();
        let input = HookTrustInput {
            subject: subject(),
            reviewed: &reviewed,
            by: "owner",
        };
        store.trust(input).await.unwrap();
    }

    // No hook is trusted on Windows (`open_hook_trust_store`).
    #[cfg(unix)]
    #[test]
    fn with_the_trust_store_itself_a_re_trust_of_another_definition_under_the_reference_sends_nothing() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let fixture = Rc::new(Fixture::new());
            let store = open_hook_trust_store(&fixture.store_dir, HookTrustStoreOptions::default());
            let store = Rc::new(store.unwrap());
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            trust(&store, &fixture, &notify.hook).await;
            // Trust the edited definition once the intent is recorded.
            let edited = http("notify", "run.started", &format!("{}/edited", sink.url));
            let changing: HookHttpRunner = {
                let (store, fixture) = (store.clone(), fixture.clone());
                Rc::new(move |request, mut options| {
                    let recorded = options.before_send.take();
                    let (store, fixture, edited) = (store.clone(), fixture.clone(), edited.clone());
                    options.before_send = Some(Rc::new(move || {
                        let (store, fixture, edited) = (store.clone(), fixture.clone(), edited.clone());
                        let recorded = recorded.clone().unwrap();
                        Box::pin(async move {
                            recorded().await?;
                            trust(&store, &fixture, &edited).await;
                            Ok(())
                        })
                    }));
                    Box::pin(run_hook_http(request, options))
                })
            };
            let daemon = notify
                .deliver(|options| {
                    options.setup.trust = store.clone();
                    options.setup.http = Some(HookHttpSettings {
                        runner: Some(changing),
                        ..HookHttpSettings::default()
                    });
                })
                .await;
            assert_eq!(sink.connections.get(), 0);
            assert_eq!(end(&daemon.journaled().await[0]), ("failed", Some("untrusted"), 1));

            // And with the definition it holds trusted throughout, the same store lets it through.
            let again = Observed::new(&fixture, http("again", "run.started", &sink.url));
            trust(&store, &fixture, &again.hook).await;
            again.deliver(|options| options.setup.trust = store.clone()).await;
            assert_eq!(sink.count(), 1);
        });
    }

    #[test]
    fn a_request_that_already_left_before_a_revocation_is_unaffected() {
        local(async {
            let revoke: Rc<RefCell<Option<Box<dyn Fn()>>>> = Rc::default();
            let revoking = revoke.clone();
            let sink = Sink::new(Rc::new(move || {
                revoking.borrow().as_ref().unwrap()();
                answer(204, "")()
            }))
            .await;
            let fixture = Fixture::new();
            let notify = Observed::new(&fixture, http("notify", "run.started", &sink.url));
            let (grants, hook) = (notify.grants.clone(), notify.hook.clone());
            *revoke.borrow_mut() = Some(Box::new(move || grants.revoke(&hook)));
            let daemon = notify.deliver(|_| {}).await;
            assert_eq!(sink.count(), 1);
            assert_eq!(end(&daemon.journaled().await[0]), ("succeeded", None, 1));
            assert_eq!(effect_ends(&fixture).await, [(1, EffectState::Success, None)]);
        });
    }

    /// `asked`'s hook, whose trust `change` changes in its use check.
    fn losing_trust(hook: DeclaredHook, change: fn(&Grants, &DeclaredHook)) -> Asked {
        let grants = Grants::of(std::slice::from_ref(&hook));
        let (held, changed) = (grants.clone(), hook.clone());
        Asked {
            trust: grants,
            secrets: Some(changing_in_the_use_check(move || change(&held, &changed))),
            ..Asked::new(hook)
        }
    }

    fn revoke(grants: &Grants, hook: &DeclaredHook) {
        grants.revoke(hook);
    }

    fn trust_another(grants: &Grants, hook: &DeclaredHook) {
        grants.grant(hook, "other", "2026-12-11T00:00:00.000Z");
    }

    #[test]
    fn at_run_admit_trust_lost_after_its_check_sends_nothing_and_fails_closed() {
        local(async {
            for change in [revoke, trust_another] {
                let sink = Sink::new(answer(204, "")).await;
                let asked = losing_trust(with_secret("g", "run.admit", &sink.url), change);
                let (decision, failed) = asked.admit().await;
                assert_eq!(decision, Decision::Block);
                assert_eq!(sink.connections.get(), 0);
                assert_eq!(failed.len(), 1);
                assert_eq!((failed[0].reason, failed[0].counted), ("untrusted", Decision::Block));
            }
        });
    }

    #[track_caller]
    fn assert_unsent(ran: &Json) {
        assert_eq!(ran["handler"], "http");
        assert_eq!(ran["outcome"], "failed");
        assert_eq!(ran["reasonCode"], "untrusted");
        assert_eq!(ran["attempts"], 0);
    }

    #[test]
    fn at_tool_pre_trust_revoked_after_its_check_sends_nothing_and_denies_the_call() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let asked = losing_trust(with_secret("t", "tool.pre", &sink.url), revoke);
            let (decision, ran) = asked.tool_pre(ToolPreDecision::Allow).await;
            assert_eq!(decision, ToolHookDecision::Deny);
            assert_eq!(sink.connections.get(), 0);
            assert_unsent(&ran);
        });
    }

    #[test]
    fn at_permission_request_trust_in_another_digest_sends_nothing_and_the_ask_stays_the_persons() {
        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let asked = losing_trust(with_secret("p", "permission.request", &sink.url), trust_another);
            let (answer, ran) = asked.permission_request().await;
            assert_eq!(answer, UNCHANGED);
            assert_eq!(sink.connections.get(), 0);
            assert_unsent(&ran);
        });
    }

    #[test]
    fn without_a_synchronous_trust_read_no_http_hook_is_posted() {
        /// Trusts every hook, and has no synchronous read.
        struct NoSynchronousRead(Rc<Grants>);

        #[async_trait::async_trait(?Send)]
        impl HookTrustReader for NoSynchronousRead {
            async fn check(
                &self,
                hook: &DeclaredHook,
                variables: &orrery_core::hooks::HookCommandVariables,
            ) -> orrery_base::Result<orrery_store::HookTrustCheck> {
                self.0.check(hook, variables).await
            }
        }

        local(async {
            let sink = Sink::new(answer(204, "")).await;
            let hook = http("g", "run.admit", &sink.url);
            let asked = Asked {
                trust: Rc::new(NoSynchronousRead(Grants::of(std::slice::from_ref(&hook)))),
                ..Asked::new(hook)
            };
            assert_eq!(asked.admit().await.0, Decision::Block);
            assert_eq!(sink.connections.get(), 0);
        });
    }
}
