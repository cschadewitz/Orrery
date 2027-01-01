//! Asks a configured agent an eval judge's question (#2468, incubating flag `evals`): the [`EvalJudgeAsk`]
//! that `grade_with_eval_judge` in `orrery-core` is given.
//!
//! Each question starts an agent of its own and stops it afterwards. A trial takes minutes, so the seconds
//! that costs do not matter, and nothing is left running between experiments.
//!
//! Naming the agent in a suite is the person's say that it may be asked, on whatever sign-in it has. The
//! agent's own route must be on, as for a step. How many questions there are is the suite's trials times its
//! judges, which the runner bounds.
//!
//! From packages/agents/src/ask-agent/eval-judge.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, JsonObject, Logger, OrreryError, Promise, Result, json};
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_core::evals::{self, EvalJudgeAnswer, EvalJudgeAsk, EvalJudgeQuestion, EvalJudgeReply};
use orrery_js::json as js;
use orrery_model::evals::Cost;
use orrery_model::features::feature_enabled;
use orrery_model::{AgentSelector, AgentSpec, EVALS_FLAG, EvalUsage};
use orrery_schema::Parse as _;

use super::agent::{AgentAskRoute, ask_route};
use super::asker::{AgentAnswer, AgentAskerOptions, AskOptions, open_agent_asker};
use super::errors::AgentAskFailed;

#[derive(Clone)]
pub struct EvalJudgeAskOptions {
    /// The configuration's agent for a selector. Fails when there is none, as `HostRegistry::resolve` does.
    pub resolve_agent: Rc<dyn Fn(&AgentSelector) -> Result<AgentSpec>>,
    /// The Node process that holds the Claude Agent SDK. Without it a judge on that route gives no answer.
    pub claude_adapter: Option<ClaudeAdapterProgram>,
    /// Gets fixed codes only: what an agent or its start failed with can hold anything, so it is not logged.
    pub logger: Rc<dyn Logger>,
}

/// What a judge that was not asked cost.
fn not_asked() -> EvalUsage {
    EvalUsage {
        turns: Some(0),
        ..EvalUsage::new(true)
    }
}

/// What a question that was sent cost. Without an answer, a cost the agent had reported is the least it
/// spent. An agent names its own currency, so one that a grade could not hold counts as not reported.
fn usage_of(cost: Option<Cost>, answered: bool) -> EvalUsage {
    let usage = EvalUsage {
        turns: Some(1),
        cost_complete: answered && cost.is_some(),
        costs: cost.into_iter().collect(),
    };
    EvalUsage::parse(&js::to_value(&usage)).unwrap_or_else(|_| EvalUsage {
        turns: Some(1),
        ..EvalUsage::new(false)
    })
}

fn code_of(error: &OrreryError) -> &str {
    if error.is_orrery() {
        error.code().as_str()
    } else {
        "unknown"
    }
}

/// The two routes that are features are named after them.
fn is_on(route: AgentAskRoute) -> bool {
    route == AgentAskRoute::Acp || feature_enabled(route.as_str())
}

pub fn eval_judge_ask(options: EvalJudgeAskOptions) -> EvalJudgeAsk {
    Rc::new(move |selector, question, asked| {
        let options = options.clone();
        // It goes on to its end, and stops its agent, whether or not anybody waits for it.
        Box::pin(async move { Promise::start(ask(options, selector, question, asked)).await })
    })
}

async fn ask(
    options: EvalJudgeAskOptions,
    selector: AgentSelector,
    question: EvalJudgeQuestion,
    asked: evals::EvalJudgeAskOptions,
) -> Result<EvalJudgeReply> {
    if !feature_enabled(EVALS_FLAG) {
        let message = format!("evals need the {EVALS_FLAG} feature on");
        return Err(OrreryError::new(ErrorCode::NotSupported, message));
    }
    let logger = &options.logger;
    let agent = match (options.resolve_agent)(&selector) {
        Ok(agent) => agent,
        Err(error) => {
            logger.warn(
                "an eval judge's agent was not found",
                json!({ "code": code_of(&error) }),
            );
            return Ok(EvalJudgeReply {
                agent_id: None,
                model: None,
                usage: not_asked(),
                answer: EvalJudgeAnswer::Failed("The configuration has no agent for this judge.".to_owned()),
            });
        }
    };
    let agent_id = agent.id.clone();
    let route = ask_route(&agent);
    let failed = |reason: String, usage: EvalUsage| EvalJudgeReply {
        agent_id: Some(agent_id.clone()),
        model: None,
        usage,
        answer: EvalJudgeAnswer::Failed(reason),
    };
    if !is_on(route) {
        let route = route.as_str();
        let reason = format!("The judge's agent needs the {route} feature, which is off.");
        return Ok(failed(reason, not_asked()));
    }

    let sent = Rc::new(Cell::new(false));
    match put(&options, agent, question, asked, sent.clone()).await {
        Ok(answer) => Ok(EvalJudgeReply {
            agent_id: Some(agent_id.clone()),
            model: answer.model,
            usage: usage_of(answer.cost, true),
            answer: EvalJudgeAnswer::Text(answer.text),
        }),
        Err(error) => {
            let Some(why) = error.downcast_ref::<AgentAskFailed>() else {
                return Err(error);
            };
            let (route, code, sent) = (route.as_str(), why.code.as_str(), sent.get());
            logger.warn(
                "an eval judge did not answer",
                json!({ "agentId": agent_id, "route": route, "code": code, "sent": sent }),
            );
            let usage = if sent {
                usage_of(why.cost.clone(), false)
            } else {
                not_asked()
            };
            Ok(failed(format!("The judge gave no answer: {why}."), usage))
        }
    }
}

/// Puts the question to an agent started for it. `sent` says whether it got as far as the agent. Fails with
/// [`AgentAskFailed`], or with what the caller's own last check failed with.
async fn put(
    options: &EvalJudgeAskOptions,
    agent: AgentSpec,
    question: EvalJudgeQuestion,
    asked: evals::EvalJudgeAskOptions,
    sent: Rc<Cell<bool>>,
) -> Result<AgentAnswer> {
    let EvalJudgeQuestion { system, schema, text } = question;
    let schema = match schema {
        Json::Object(schema) => schema,
        _ => JsonObject::new(),
    };
    let asker = open_agent_asker(AgentAskerOptions {
        claude_adapter: options.claude_adapter.clone(),
        model: agent.default_model.clone(),
        starts_next: false,
        signal: asked.signal.clone(),
        ..AgentAskerOptions::new(agent, system, schema)
    })
    .await?;
    let answer = async {
        if let Some(before_send) = &asked.before_send {
            before_send().await?;
        }
        let once = AskOptions {
            signal: Some(asked.signal.clone()),
            before_send: Some(Box::new(move |_| {
                sent.set(true);
                Ok(())
            })),
        };
        Ok(asker.ask(&text, once).await?)
    };
    let answer = answer.await;
    // The answer does not wait for the process to stop.
    drop(asker.close());
    answer
}
