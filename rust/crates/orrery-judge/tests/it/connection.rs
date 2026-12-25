//! A judge assembled from its configuration: from
//! packages/agents/test/plain-rule-connection-701.test.ts. Which configurations are complete is in
//! `vectors`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, Result, json};
use orrery_contracts::agents::{PlainRuleJudgeOutcome, PlainRuleOutcome, PlainRuleVerdict};
use orrery_judge::connection::{
    ConsumeCredential, JudgeCredentialBinding, JudgeCredentialService, JudgeCredentialUse, OpaqueCredentialRef,
};
use orrery_judge::judge_budget::{
    DaemonJudgeBudgetDirs, DaemonJudgeBudgetOptions, JudgeBudgetInitResult, daemon_judge_budget,
};
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_connection::{
    PlainRuleConnectionRefusal, PlainRuleDisclosureGrant, PlainRuleJudgeServices, PreparedPlainRuleJudge,
    PreparedPlainRuleProvider, prepare_plain_rule_judge,
};
use orrery_judge::secret_credentials::{SecretJudgeCredentialOptions, SecretJudgeCredentials};
use orrery_testkit::local;
use serde_json::Value;

use crate::support::{
    Calls, FAR, Grants, Handler, Provider, aborted, answer, boom, grant_state, loopback, read_input, response, send,
    signal,
};

const KEY: &str = "sk-test-connection";
const JSON: (&str, &str) = ("content-type", "application/json");

/// A provider that covers every rule, in the shape of whichever API it is asked by.
async fn provider(verdict: &'static str) -> Provider {
    let handler: Handler = Rc::new(move |seen, stream| {
        let body: Value = orrery_js::json::parse(&seen.body).unwrap();
        let messages = body["messages"].as_array().unwrap();
        let frame = messages.last().unwrap()["content"].as_str().unwrap();
        let text = answer(frame, verdict);
        let answer = if seen.header("x-api-key").is_some() {
            json!({
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "text", "text": text }],
                "stop_reason": "end_turn",
            })
        } else {
            let message = json!({ "role": "assistant", "content": text, "refusal": null });
            json!({ "choices": [{ "index": 0, "finish_reason": "stop", "message": message }] })
        };
        Box::pin(async move { send(stream, &response(200, &[JSON], answer.to_string().as_bytes())).await })
    });
    Provider::start("/v1/messages", handler).await
}

fn credentials(pinned: &str, authorized: Rc<Cell<bool>>) -> Rc<dyn JudgeCredentialService> {
    let secrets: orrery_model::SecretsConfig = serde_json::from_value(json!({
        "judge-key": { "host": "local", "provider": "env", "name": "X", "destination": pinned },
    }))
    .unwrap();
    Rc::new(SecretJudgeCredentials::new(SecretJudgeCredentialOptions {
        secrets: Rc::new(move || Some(secrets.clone())),
        host: serde_json::from_value(json!({ "id": "local", "type": "local" })).unwrap(),
        authorize: Rc::new(|_| Box::pin(async { Ok(()) })),
        authorized_now: Rc::new(move |_| authorized.get()),
        agent_id: "agent-a".into(),
        read: Some(Rc::new(|_, _, _| Box::pin(async { Ok(KEY.to_owned()) }))),
    }))
}

fn services(provider: &Provider) -> PlainRuleJudgeServices {
    PlainRuleJudgeServices {
        credentials: credentials(&provider.destination, Rc::new(Cell::new(true))),
        disclosure: Rc::new(Grants::default()),
        budget: Rc::new(Calls::default()),
        agents: None,
        fetch: Some(loopback()),
        now: None,
    }
}

fn config(provider: &Provider, more: Value) -> Value {
    let mut config = json!({
        "provider": { "kind": "anthropic" },
        "destination": provider.destination,
        "credential": "judge-key",
    });
    config
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    config
}

async fn prepare(
    config: Value,
    services: PlainRuleJudgeServices,
) -> std::result::Result<PreparedPlainRuleJudge, PlainRuleConnectionRefusal> {
    prepare_plain_rule_judge(Some(&config), services, &signal(), PlainRuleActionClass::Read).await
}

async fn ask(made: &PreparedPlainRuleJudge) -> PlainRuleJudgeOutcome {
    let out = (made.judge)(read_input(), signal()).await.unwrap();
    assert_eq!(out.judge_config_ref, made.judge_config_ref);
    out
}

async fn assert_unavailable(made: &PreparedPlainRuleJudge) {
    assert_eq!(ask(made).await.verdict, PlainRuleVerdict::Unavailable);
}

#[test]
fn sends_the_key_only_to_the_pinned_destination_and_the_rule_allows() {
    local(async {
        let provider = provider("covered").await;
        let made = prepare(config(&provider, json!({})), services(&provider))
            .await
            .unwrap();
        assert!(matches!(&made.provider, PreparedPlainRuleProvider::Hosted(hosted) if hosted.kind() == "anthropic"));
        let out = ask(&made).await;
        assert_eq!(
            (out.outcome, out.rule_id.as_deref()),
            (PlainRuleOutcome::Allow, Some("pr_docs"))
        );
        let seen = provider.seen.borrow()[0].clone();
        assert_eq!(
            (seen.path.as_str(), seen.header("x-api-key")),
            ("/v1/messages", Some(KEY))
        );
        assert_eq!(seen.header("authorization"), None);
        assert_eq!(seen.header("anthropic-version"), Some("2026-10-21"));
        assert!(!seen.body.contains(KEY) && !made.judge_config_ref.contains(KEY));

        let open_ai = json!({ "provider": { "kind": "openai-compatible", "model": "small-model" } });
        let made = prepare(config(&provider, open_ai), services(&provider)).await.unwrap();
        assert_eq!(ask(&made).await.outcome, PlainRuleOutcome::Allow);
        let seen = provider.seen.borrow()[1].clone();
        assert_eq!(seen.header("authorization"), Some(format!("Bearer {KEY}").as_str()));
        assert_eq!(seen.header("x-api-key"), None);
    });
}

#[test]
fn rechecks_the_grant_at_every_send() {
    local(async {
        let provider = provider("not-covered").await;
        let grants = Rc::new(Grants::default());
        let with = PlainRuleJudgeServices {
            disclosure: Rc::clone(&grants) as _,
            ..services(&provider)
        };
        let made = prepare(config(&provider, json!({})), with).await.unwrap();
        for _ in 0..2 {
            assert_eq!(ask(&made).await.outcome, PlainRuleOutcome::NoMatch);
        }
        assert_eq!((grants.checks.get(), grants.now_checks.get()), (2, 2));
        let queries = grants.queries.borrow();
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].destination, provider.destination);
        assert_eq!(provider.seen.borrow().len(), 2);
    });
}

#[test]
fn a_grant_revoked_changed_or_expired_by_then_stops_the_send() {
    local(async {
        let provider = provider("covered").await;
        let past = "2000-01-01T00:00:00Z";
        let stopping: Vec<Grants> = vec![
            Grants {
                current: Box::new(|| Ok(Some(grant_state("g2", FAR)))),
                ..Grants::default()
            },
            Grants {
                current: Box::new(|| Ok(None)),
                ..Grants::default()
            },
            Grants {
                current: Box::new(|| Err(boom())),
                ..Grants::default()
            },
            Grants {
                current: Box::new(move || Ok(Some(grant_state("g1", past)))),
                ..Grants::default()
            },
            // The awaited recheck still passes, and the one at the dispatch itself does not.
            Grants {
                current_now: Box::new(|| Ok(Some(grant_state("g2", FAR)))),
                ..Grants::default()
            },
            Grants {
                current_now: Box::new(move || Ok(Some(grant_state("g1", past)))),
                ..Grants::default()
            },
            Grants {
                current_now: Box::new(|| Err(boom())),
                ..Grants::default()
            },
            Grants {
                current_now: Box::new(|| Ok(Some(grant_state("g1", "soon")))),
                ..Grants::default()
            },
        ];
        for grants in stopping {
            let with = PlainRuleJudgeServices {
                disclosure: Rc::new(grants),
                ..services(&provider)
            };
            let made = prepare(config(&provider, json!({})), with).await.unwrap();
            assert_unavailable(&made).await;
        }
        assert!(provider.seen.borrow().is_empty());
    });
}

#[test]
fn a_call_cancelled_during_the_recheck_or_a_use_revoked_at_the_hand_off_is_not_sent() {
    local(async {
        let provider = provider("covered").await;
        let controller = AbortController::new();
        let stop = controller.clone();
        let cancelling = Grants {
            current: Box::new(move || {
                stop.abort_default();
                Ok(Some(grant_state("g1", FAR)))
            }),
            ..Grants::default()
        };
        let with = PlainRuleJudgeServices {
            disclosure: Rc::new(cancelling),
            ..services(&provider)
        };
        let made = prepare(config(&provider, json!({})), with).await.unwrap();
        (made.judge)(read_input(), controller.signal()).await.unwrap();

        let authorized = Rc::new(Cell::new(true));
        let with = PlainRuleJudgeServices {
            credentials: credentials(&provider.destination, Rc::clone(&authorized)),
            ..services(&provider)
        };
        let made = prepare(config(&provider, json!({})), with).await.unwrap();
        authorized.set(false);
        assert_unavailable(&made).await;
        assert!(provider.seen.borrow().is_empty());
    });
}

#[test]
fn a_spent_budget_leases_no_key_and_sends_nothing() {
    local(async {
        let provider = provider("covered").await;
        let made = prepare(
            config(&provider, json!({ "limits": { "maxCallsPerDay": 2 } })),
            services(&provider),
        )
        .await
        .unwrap();
        for _ in 0..2 {
            assert_eq!(ask(&made).await.outcome, PlainRuleOutcome::Allow);
        }
        assert_unavailable(&made).await;
        assert_eq!(provider.seen.borrow().len(), 2);
    });
}

#[test]
fn every_judge_on_one_key_and_destination_shares_the_daemons_budget() {
    local(async {
        let provider = provider("covered").await;
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let dirs = DaemonJudgeBudgetDirs {
            state_dir: path("state"),
            anchor_dir: path("anchor"),
        };
        // 2026-11-22, and the day after: the day a budget is started on is spent.
        let now = Rc::new(Cell::new(1_795_341_600_000.0));
        let daemon = || {
            let now = Rc::clone(&now);
            let options = DaemonJudgeBudgetOptions {
                now: Some(Rc::new(move || now.get())),
                ..DaemonJudgeBudgetOptions::default()
            };
            daemon_judge_budget(&dirs, options).unwrap()
        };
        let day = "2026-11-22".to_owned();
        assert_eq!(daemon().initialize().await, JudgeBudgetInitResult::Initialized { day });
        now.set(now.get() + 86_400_000.0);
        let prepared = async || {
            let with = PlainRuleJudgeServices {
                budget: Rc::new(daemon()),
                ..services(&provider)
            };
            let limited = config(&provider, json!({ "limits": { "maxCallsPerDay": 2 } }));
            prepare(limited, with).await.unwrap()
        };
        let (first, second) = (prepared().await, prepared().await);
        // Unqualified until a reviewed daemon integration enforces its storage prerequisites.
        assert!(!first.durable_budget);
        assert_eq!(ask(&first).await.outcome, PlainRuleOutcome::Allow);
        assert_eq!(ask(&second).await.outcome, PlainRuleOutcome::Allow);
        assert_unavailable(&prepared().await).await;
        assert_eq!(provider.seen.borrow().len(), 2);
    });
}

#[test]
fn the_config_ref_follows_the_limits_the_budget_and_the_grant() {
    local(async {
        let provider = provider("covered").await;
        let reference = async |limits: Value, change: &dyn Fn(&mut PlainRuleJudgeServices)| {
            let mut with = services(&provider);
            change(&mut with);
            let made = prepare(config(&provider, json!({ "limits": limits })), with).await;
            made.unwrap().judge_config_ref
        };
        let base = reference(json!({}), &|_| ()).await;
        let spelled = json!({ "timeoutMs": 5_000, "maxCallsPerDay": 200 });
        assert_eq!(reference(spelled, &|_| ()).await, base);
        let mut refs = vec![
            base,
            reference(json!({ "maxCallsPerDay": 10 }), &|_| ()).await,
            reference(json!({ "timeoutMs": 2_000 }), &|_| ()).await,
            reference(json!({}), &|with| {
                with.budget = Rc::new(Calls {
                    durable: true,
                    ..Calls::default()
                });
            })
            .await,
            reference(json!({}), &|with| {
                with.disclosure = Rc::new(Grants {
                    find: Box::new(|grant| {
                        Ok(Some(PlainRuleDisclosureGrant {
                            revision: "g2".into(),
                            ..grant
                        }))
                    }),
                    ..Grants::default()
                });
            })
            .await,
        ];
        refs.sort();
        refs.dedup();
        assert_eq!(refs.len(), 5);
    });
}

/// A credential service that says `binding` of any reference, and hands nothing over.
struct Says(Result<Option<JudgeCredentialBinding>>);

#[async_trait(?Send)]
impl JudgeCredentialService for Says {
    async fn describe(
        &self,
        _reference: &OpaqueCredentialRef,
        _signal: &AbortSignal,
    ) -> Result<Option<JudgeCredentialBinding>> {
        self.0.clone()
    }

    async fn with_credential(
        &self,
        _reference: &OpaqueCredentialRef,
        _usage: &JudgeCredentialUse,
        _signal: &AbortSignal,
        _consume: ConsumeCredential,
        _before_handoff: Option<LocalBoxFuture<'static, Result<()>>>,
    ) -> Result<String> {
        unreachable!("no key is leased")
    }
}

#[test]
fn refuses_what_is_missing_or_does_not_match() {
    use PlainRuleConnectionRefusal as Refusal;
    local(async {
        let provider = provider("covered").await;
        let refused = async |more: Value, change: &dyn Fn(&mut PlainRuleJudgeServices)| {
            let mut with = services(&provider);
            change(&mut with);
            prepare(config(&provider, more), with).await.err()
        };
        let none: &dyn Fn(&mut PlainRuleJudgeServices) = &|_| ();
        for (more, reason) in [
            (json!({ "extra": 1 }), Refusal::IncompleteConfig),
            (json!({ "provider": { "kind": "other" } }), Refusal::ProviderInvalid),
            (
                json!({ "destination": "http://127.0.0.1/v1" }),
                Refusal::DestinationInvalid,
            ),
            (json!({ "credential": "nope" }), Refusal::CredentialBindingMissing),
        ] {
            assert_eq!(refused(more, none).await, Some(reason));
        }
        let binding = |ref_id: &str, destination: &str, available| JudgeCredentialBinding {
            ref_id: ref_id.into(),
            destination: destination.into(),
            available,
        };
        let here = provider.destination.as_str();
        for (says, reason) in [
            (
                Ok(Some(binding("secret:other", here, true))),
                Refusal::CredentialBindingMissing,
            ),
            (
                Ok(Some(binding("secret:judge-key", "https://other.example/", true))),
                Refusal::CredentialDestinationMismatch,
            ),
            (
                Ok(Some(binding("secret:judge-key", here, false))),
                Refusal::CredentialUnavailable,
            ),
            (Err(boom()), Refusal::CredentialUnavailable),
        ] {
            let says = Rc::new(Says(says));
            let seen = refused(json!({}), &|with| with.credentials = Rc::clone(&says) as _).await;
            assert_eq!(seen, Some(reason));
        }
        // An agent's own sign-in, with no agents to ask.
        let on_agent = json!({ "provider": { "kind": "acp", "agent": "a", "billing": "unverified" } });
        let made = prepare(on_agent, services(&provider)).await;
        assert_eq!(made.err(), Some(Refusal::IncompleteConfig));
        let config = config(&provider, json!({}));
        let class = PlainRuleActionClass::Read;
        let cancelled = prepare_plain_rule_judge(Some(&config), services(&provider), &aborted(), class).await;
        assert_eq!(cancelled.err(), Some(Refusal::Cancelled));
        assert!(provider.seen.borrow().is_empty());
    });
}

#[test]
fn needs_the_persons_grant_for_exactly_this() {
    use PlainRuleConnectionRefusal as Refusal;
    type Change = fn(&mut PlainRuleDisclosureGrant);
    local(async {
        let provider = provider("covered").await;
        let refused = async |grants: Grants| {
            let with = PlainRuleJudgeServices {
                disclosure: Rc::new(grants),
                ..services(&provider)
            };
            prepare(config(&provider, json!({})), with).await.err()
        };
        let changes: [(Change, Refusal); 8] = [
            (
                |grant| grant.query.destination = "https://other.example/v1".into(),
                Refusal::DisclosureGrantMismatch,
            ),
            (
                |grant| grant.query.provider_version = "other".into(),
                Refusal::DisclosureGrantMismatch,
            ),
            (
                |grant| grant.query.request_schema = "other".into(),
                Refusal::DisclosureGrantMismatch,
            ),
            (
                |grant| grant.query.purpose = "agent".into(),
                Refusal::DisclosureGrantMismatch,
            ),
            (|grant| grant.grant_ref.clear(), Refusal::DisclosureGrantMismatch),
            (|grant| grant.revision.clear(), Refusal::DisclosureGrantMismatch),
            (
                |grant| grant.expires_at = "2000-01-01T00:00:00Z".into(),
                Refusal::DisclosureGrantExpired,
            ),
            (
                |grant| grant.expires_at = "never".into(),
                Refusal::DisclosureGrantExpired,
            ),
        ];
        for (change, reason) in changes {
            let grants = Grants {
                find: Box::new(move |mut grant| {
                    change(&mut grant);
                    Ok(Some(grant))
                }),
                ..Grants::default()
            };
            assert_eq!(refused(grants).await, Some(reason));
        }
        let missing = Grants {
            find: Box::new(|_| Ok(None)),
            ..Grants::default()
        };
        assert_eq!(refused(missing).await, Some(Refusal::DisclosureGrantMissing));
        let failing = Grants {
            find: Box::new(|_| Err(boom())),
            ..Grants::default()
        };
        assert_eq!(refused(failing).await, Some(Refusal::DisclosureUnavailable));
    });
}

#[test]
fn a_preparation_cancelled_while_it_looks_something_up_is_cancelled() {
    local(async {
        let provider = provider("covered").await;
        let controller = AbortController::new();
        let stop = RefCell::new(Some(controller.clone()));
        let grants = Grants {
            find: Box::new(move |grant| {
                if let Some(stop) = stop.take() {
                    stop.abort_default();
                }
                Ok(Some(grant))
            }),
            ..Grants::default()
        };
        let with = PlainRuleJudgeServices {
            disclosure: Rc::new(grants),
            ..services(&provider)
        };
        let config = config(&provider, json!({}));
        let class = PlainRuleActionClass::Read;
        let made = prepare_plain_rule_judge(Some(&config), with, &controller.signal(), class).await;
        assert_eq!(made.err(), Some(PlainRuleConnectionRefusal::Cancelled));
    });
}
