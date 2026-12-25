//! The judge's answers beside those of the TypeScript, from rust/vectors/judge.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{OrreryError, json};
use orrery_contracts::agents::{
    PlainRuleAction, PlainRuleAdvice, PlainRuleCandidate, PlainRuleJudgeInput, PlainRuleMcpCall, PlainRuleNetwork,
    PlainRuleRestrictions,
};
use orrery_judge::https_sender::{HttpsJudgeAuth, HttpsJudgeSender, HttpsJudgeSenderInvalid, HttpsJudgeSenderOptions};
use orrery_judge::judge_budget::judge_budget_key;
use orrery_judge::plain_rule::{
    PlainRuleActionClass, PlainRuleJudgeLimits, PlainRuleJudgeOptions, PlainRuleSend, PlainRuleTransport,
    create_plain_rule_judge, plain_rule_judge_config_ref,
};
use orrery_judge::plain_rule_agent::plain_rule_agent_of;
use orrery_judge::plain_rule_connection::plain_rule_disclosure_query;
use orrery_judge::plain_rule_providers::{
    PLAIN_RULE_OUTPUT_SCHEMA, PlainRuleProviderFailed, create_plain_rule_provider_transport, plain_rule_system_prompt,
    plain_rule_verdict_text, resolve_plain_rule_provider,
};
use orrery_model::AgentSpec;
use orrery_testkit::local;
use orrery_vectors::{Answer, load};
use serde::Deserialize;
use serde_json::Value;

use crate::support::{boom, signal};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Limits {
    timeout_ms: Option<i64>,
    max_pending: Option<i64>,
    max_calls: Option<i64>,
    max_command_bytes: Option<i64>,
    max_reply_bytes: Option<i64>,
    max_rules: Option<i64>,
}

impl Limits {
    fn over_defaults(&self) -> PlainRuleJudgeLimits {
        let base = PlainRuleJudgeLimits::default();
        PlainRuleJudgeLimits {
            timeout_ms: self.timeout_ms.unwrap_or(base.timeout_ms),
            max_pending: self.max_pending.unwrap_or(base.max_pending),
            max_calls: self.max_calls.unwrap_or(base.max_calls),
            max_command_bytes: self.max_command_bytes.unwrap_or(base.max_command_bytes),
            max_reply_bytes: self.max_reply_bytes.unwrap_or(base.max_reply_bytes),
            max_rules: self.max_rules.unwrap_or(base.max_rules),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JudgeCase {
    input: Value,
    action_class: Option<String>,
    #[serde(default)]
    advice_only: bool,
    #[serde(default)]
    limits: Limits,
    reply: Option<String>,
}

fn class(name: &str) -> PlainRuleActionClass {
    PlainRuleActionClass::parse(name).unwrap()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn judge_input(input: &Value) -> PlainRuleJudgeInput {
    let action = &input["action"];
    let given = |key: &str| action.get(key);
    let flag = |value: &Value| value.as_bool().unwrap();
    PlainRuleJudgeInput {
        rules: input["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| PlainRuleCandidate {
                rule_id: text(&rule["ruleId"]),
                rule_revision: text(&rule["ruleRevision"]),
                criterion: text(&rule["criterion"]),
            })
            .collect(),
        restrictions: PlainRuleRestrictions {
            deny: flag(&input["restrictions"]["deny"]),
            ask: flag(&input["restrictions"]["ask"]),
        },
        action: PlainRuleAction {
            kind: text(&action["kind"]),
            title: text(&action["title"]),
            locations: action["locations"].as_array().unwrap().iter().map(text).collect(),
            in_workspace: flag(&action["inWorkspace"]),
            targets_verified: flag(&action["targetsVerified"]),
            mcp: given("mcp").map(|mcp| PlainRuleMcpCall {
                server: text(&mcp["server"]),
                tool: text(&mcp["tool"]),
                arguments: text(&mcp["arguments"]),
            }),
            command: given("command").map(text),
            network: given("network").map(|network| PlainRuleNetwork {
                host: text(&network["host"]),
                protocol: text(&network["protocol"]),
            }),
            advice: given("advice").map(|advice| PlainRuleAdvice {
                about: text(&advice["about"]),
                evidence: text(&advice["evidence"]),
            }),
        },
    }
}

#[test]
fn sends_and_decides_as_the_typescript_does() {
    load("judge/plain-rule.judge").check(|case| {
        let JudgeCase {
            input,
            action_class,
            advice_only,
            limits,
            reply,
        } = case.input();
        let sent = Rc::new(RefCell::new(None));
        let send: PlainRuleSend = {
            let sent = Rc::clone(&sent);
            Rc::new(move |frame, _| {
                let value: Value = orrery_js::json::parse(&frame).unwrap();
                let id = text(&value["requestId"]);
                *sent.borrow_mut() = Some(frame.replacen(&id, "ID", 1));
                let reply = reply
                    .as_ref()
                    .map(|reply| reply.replacen("\"ID\"", &format!("\"{id}\""), 1))
                    .ok_or_else(boom);
                Box::pin(async move { reply })
            })
        };
        let judge = create_plain_rule_judge(PlainRuleJudgeOptions {
            limits: limits.over_defaults(),
            action_class: action_class.as_deref().map_or(PlainRuleActionClass::Read, class),
            advice_only,
            ..PlainRuleJudgeOptions::new(PlainRuleTransport {
                version: "fixture/v1".into(),
                send,
            })
        });
        let out = local(async { judge(judge_input(&input), signal()).await.unwrap() });
        let verdicts: Vec<Value> = out
            .verdicts
            .iter()
            .map(|rule| {
                json!({
                    "ruleId": rule.rule_id,
                    "verdict": rule.verdict.as_str(),
                    "reasonCode": rule.reason_code.as_str(),
                })
            })
            .collect();
        Answer::json(&json!({
            "frame": *sent.borrow(),
            "outcome": out.outcome.as_str(),
            "verdict": out.verdict.as_str(),
            "ruleId": out.rule_id,
            "ruleRevision": out.rule_revision,
            "reasonCode": out.reason_code.map(|code| code.as_str()),
            "verdicts": verdicts,
            "judgeConfigRef": out.judge_config_ref,
        }))
    });
}

#[test]
fn names_its_configuration() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Ref {
        version: String,
        limits: Limits,
        action_class: String,
    }
    load("judge/plain-rule.config-ref").check(|case| {
        let Ref {
            version,
            limits,
            action_class,
        } = case.input();
        Answer::json(&plain_rule_judge_config_ref(
            &version,
            &limits.over_defaults(),
            class(&action_class),
        ))
    });
}

#[test]
fn gives_the_prompt_and_the_answers_schema() {
    load("judge/plain-rule.prompt").check(|case| {
        let prompt = plain_rule_system_prompt(class(&case.input::<String>()));
        Answer::json(&json!({ "prompt": prompt, "schema": *PLAIN_RULE_OUTPUT_SCHEMA }))
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigCase {
    config: Option<Value>,
    action_class: String,
    #[serde(default)]
    agents: Vec<AgentSpec>,
}

#[test]
fn builds_each_providers_request() {
    load("judge/plain-rule.provider").check(|case| {
        let ConfigCase {
            config, action_class, ..
        } = case.input();
        let class = class(&action_class);
        let body = Rc::new(RefCell::new(None));
        let sent = Rc::clone(&body);
        let post: PlainRuleSend = Rc::new(move |text, _| {
            *sent.borrow_mut() = Some(text);
            Box::pin(async { Err(boom()) })
        });
        let Some((provider, transport)) = create_plain_rule_provider_transport(config.as_ref(), post, class) else {
            assert!(resolve_plain_rule_provider(config.as_ref()).is_none());
            return Answer::json(&Value::Null);
        };
        local(async { (transport.send)(r#"{"schema":"x","requestId":"é"}"#.into(), signal()).await }).unwrap_err();
        let (auth, headers) = provider.sender_options();
        let auth = match auth {
            HttpsJudgeAuth::Bearer => "bearer",
            HttpsJudgeAuth::XApiKey => "x-api-key",
        };
        Answer::json(&json!({
            "version": transport.version,
            "same": provider.version(class) == transport.version,
            "body": *body.borrow(),
            "auth": auth,
            "headers": headers,
        }))
    });
}

#[test]
fn takes_only_a_closed_answer_from_a_provider() {
    #[derive(Deserialize)]
    struct Raw {
        kind: String,
        raw: String,
    }
    load("judge/plain-rule.answer").check(|case| {
        let Raw { kind, raw } = case.input();
        let config = match kind.as_str() {
            "anthropic" => json!({ "kind": kind }),
            _ => json!({ "kind": kind, "model": "gpt-small" }),
        };
        let post: PlainRuleSend = Rc::new(move |_, _| {
            let raw = raw.clone();
            Box::pin(async move { Ok(raw) })
        });
        let (_, transport) =
            create_plain_rule_provider_transport(Some(&config), post, PlainRuleActionClass::Read).unwrap();
        let answered: Result<String, OrreryError> = local(async { (transport.send)("{}".into(), signal()).await });
        Answer::json(&match answered {
            Ok(text) => json!({ "ok": text }),
            Err(error) => {
                let failed = error.downcast_ref::<PlainRuleProviderFailed>().unwrap();
                json!({ "code": failed.0.as_str(), "message": error.message() })
            }
        })
    });
}

#[test]
fn refuses_an_answer_that_is_not_canonical_json() {
    load("judge/plain-rule.verdict-text").check(|case| {
        Answer::json(&match plain_rule_verdict_text(&case.input::<String>()) {
            Ok(text) => json!({ "ok": text }),
            Err(failed) => json!({ "code": failed.0.as_str() }),
        })
    });
}

#[test]
fn asks_for_the_same_disclosure() {
    load("judge/connection.disclosure").check(|case| {
        let ConfigCase {
            config,
            action_class,
            agents,
        } = case.input();
        let query = plain_rule_disclosure_query(config.as_ref(), class(&action_class), &agents).map(|query| {
            json!({
                "purpose": query.purpose,
                "destination": query.destination,
                "providerVersion": query.provider_version,
                "requestSchema": query.request_schema,
            })
        });
        let agent = plain_rule_agent_of(config.as_ref(), &agents).map(|agent| agent.agent);
        Answer::json(&json!({ "query": query, "agent": agent }))
    });
}

#[test]
fn makes_a_sender_for_the_same_destinations() {
    #[derive(Deserialize)]
    struct Options {
        destination: String,
        auth: String,
        headers: IndexMap<String, String>,
    }
    load("judge/connection.sender").check(|case| {
        let Options {
            destination,
            auth,
            headers,
        } = case.input();
        let made = HttpsJudgeSender::new(HttpsJudgeSenderOptions {
            destination,
            auth: match auth.as_str() {
                "bearer" => HttpsJudgeAuth::Bearer,
                _ => HttpsJudgeAuth::XApiKey,
            },
            headers,
            fetch: None,
        });
        Answer::json(&match made {
            Ok(sender) => json!({ "version": sender.version() }),
            Err(HttpsJudgeSenderInvalid::Destination) => json!({ "reason": "destination" }),
            Err(HttpsJudgeSenderInvalid::Headers) => json!({ "reason": "headers" }),
        })
    });
}

#[test]
fn keys_the_budget_by_destination_and_reference() {
    load("judge/connection.budget-key").check(|case| {
        let (destination, reference): (String, String) = case.input();
        Answer::json(&judge_budget_key(&destination, &reference))
    });
}
