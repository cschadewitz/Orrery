//! The plain-language rule judge (#701) as `serve` sets it up, from packages/cli/src/commands/index.ts:
//! prepared for each session from the judge config, the run owner's key and disclosure grants and the
//! qualified budget, from each run's pinned judge settings while they match the active generation's.

use std::rc::Rc;

use orrery_auth::EngineSource;
use orrery_auth::bootstrap::AuthDirectory;
use orrery_base::{Json, JsonObject, LocalBoxFuture, Result};
use orrery_control::judge_agents::{JudgeAgents, JudgeAgentsOptions};
use orrery_control::judge_budget::{
    QualifiedJudgeBudget, QualifiedJudgeBudgetOptions, existing_judge_budget, inspect_judge_budget,
};
use orrery_control::plain_rule_judge::{
    PlainRuleJudgeSourceOptions, PlainRuleJudgeUnavailableInfo, PlainRuleJudgeUnavailableListener,
    plain_rule_judge_source, with_plain_rule_judge,
};
use orrery_fetch::Fetch;
use orrery_server::JudgeStatusSource;

use crate::bootstrap::App;
use crate::program::Context;
use crate::session_factory::claude_adapter_program;

/// Looks up the budget that a session's judge may spend, once for each session.
pub type JudgeBudgetLookup = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<QualifiedJudgeBudget>>>;

/// The person's own agents that judges ask, none of them started yet. `serve` closes them as it stops.
pub fn judge_agents(context: &Context, app: &App) -> JudgeAgents {
    JudgeAgents::new(JudgeAgentsOptions {
        logger: app.logger.clone(),
        claude_adapter: context.launch.host.as_ref().map(claude_adapter_program),
        ..JudgeAgentsOptions::default()
    })
}

/// Every session the engine opens from now on is given a judge where it can have one. For token mode only:
/// a loopback daemon keeps no grants, so a session there never gets a judge.
pub fn judge_sessions(
    app: &App,
    auth_dir: &AuthDirectory,
    engine: Rc<EngineSource>,
    agents: &JudgeAgents,
    store_dir: &str,
    workspace_id: &str,
) {
    let options = budget_options(store_dir, workspace_id);
    // Never creates budget state: only `orrery judge budget init` does (#701 activation review).
    let budget: JudgeBudgetLookup = Rc::new(move || {
        let options = options();
        Box::pin(async move { Ok(existing_judge_budget(&options).await) })
    });
    judge_sessions_with(app, auth_dir, engine, agents, budget, None);
}

/// Where the judge's setup stands, for `judge.status`: the active generation's settings and a read-only look
/// at its budget.
pub fn judge_status_source(app: &App, store_dir: &str, workspace_id: &str) -> JudgeStatusSource {
    let generations = app.generations.clone();
    let options = budget_options(store_dir, workspace_id);
    JudgeStatusSource::new(
        move || Rc::new(generations.current().snapshot.config.clone()),
        move || {
            let options = options();
            Box::pin(async move { inspect_judge_budget(&options).await })
        },
    )
}

fn budget_options(store_dir: &str, workspace_id: &str) -> impl Fn() -> QualifiedJudgeBudgetOptions + 'static {
    let (store_dir, workspace_id) = (store_dir.to_owned(), workspace_id.to_owned());
    move || QualifiedJudgeBudgetOptions {
        store_dir: store_dir.clone(),
        workspace_id: workspace_id.clone(),
        ..QualifiedJudgeBudgetOptions::default()
    }
}

/// [`judge_sessions`] with this budget. `fetch` is for tests only: a stand-in for the network, which the
/// judge's sender asks its provider through.
pub fn judge_sessions_with(
    app: &App,
    auth_dir: &AuthDirectory,
    engine: Rc<EngineSource>,
    agents: &JudgeAgents,
    budget: JudgeBudgetLookup,
    fetch: Option<Rc<dyn Fetch>>,
) {
    let generations = app.generations.clone();
    let source = plain_rule_judge_source(PlainRuleJudgeSourceOptions {
        // The active generation's, which each run's pinned judge settings must still match.
        config: Rc::new(move || (&generations.current().snapshot.config).into()),
        agents: Some(Rc::new(agents.clone())),
        budget,
        resolver: engine,
        ownership: auth_dir.ownership.clone(),
        credentials: auth_dir.credentials.clone(),
        audit: Some(auth_dir.audit.clone()),
        fetch,
    });
    let factory = &app.orchestrator.session_factory;
    factory.set(with_plain_rule_judge(factory.get(), source, Some(log_unjudged(app))));
}

fn log_unjudged(app: &App) -> PlainRuleJudgeUnavailableListener {
    let logger = app.logger.clone();
    Rc::new(move |info| logger.warn("plain-language rules are not judged in this session", fields(&info)))
}

fn fields(info: &PlainRuleJudgeUnavailableInfo) -> Json {
    let mut fields = JsonObject::from_iter([
        ("runId".to_owned(), Json::from(info.run_id.as_str())),
        ("agentId".to_owned(), Json::from(info.agent_id.as_str())),
        ("reason".to_owned(), Json::from(info.reason.as_str())),
    ]);
    if let Some(kind) = info.kind {
        fields.insert("kind".to_owned(), Json::from(kind.as_str()));
    }
    fields.into()
}
