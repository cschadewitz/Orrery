//! The plain-language rule judge (#701) as `serve` sets it up, from packages/cli/src/commands/index.ts:
//! prepared for each session from the judge config, the run owner's key and disclosure grants and the
//! qualified budget, from each run's pinned judge settings while they match the active generation's.

use std::rc::Rc;

use orrery_auth::EngineSource;
use orrery_auth::bootstrap::AuthDirectory;
use orrery_base::{Json, JsonObject, LocalBoxFuture, Result};
use orrery_control::judge_budget::{QualifiedJudgeBudget, QualifiedJudgeBudgetOptions, existing_judge_budget};
use orrery_control::plain_rule_judge::{
    PlainRuleJudgeSourceOptions, PlainRuleJudgeUnavailableInfo, PlainRuleJudgeUnavailableListener,
    plain_rule_judge_source, with_plain_rule_judge,
};
use orrery_fetch::Fetch;

use crate::bootstrap::App;

/// Looks up the budget that a session's judge may spend, once for each session.
pub type JudgeBudgetLookup = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<QualifiedJudgeBudget>>>;

/// Every session the engine opens from now on is given a judge where it can have one. For token mode only:
/// a loopback daemon keeps no grants, so a session there never gets a judge.
pub fn judge_sessions(
    app: &App,
    auth_dir: &AuthDirectory,
    engine: Rc<EngineSource>,
    store_dir: &str,
    workspace_id: &str,
) {
    let (store_dir, workspace_id) = (store_dir.to_owned(), workspace_id.to_owned());
    // Never creates budget state: only `orrery judge budget init` does (#701 activation review).
    let budget: JudgeBudgetLookup = Rc::new(move || {
        let options = QualifiedJudgeBudgetOptions {
            store_dir: store_dir.clone(),
            workspace_id: workspace_id.clone(),
            ..QualifiedJudgeBudgetOptions::default()
        };
        Box::pin(async move { Ok(existing_judge_budget(&options).await) })
    });
    judge_sessions_with(app, auth_dir, engine, budget, None);
}

/// [`judge_sessions`] with this budget. `fetch` is for tests only: a stand-in for the network, which the
/// judge's sender asks its provider through.
pub fn judge_sessions_with(
    app: &App,
    auth_dir: &AuthDirectory,
    engine: Rc<EngineSource>,
    budget: JudgeBudgetLookup,
    fetch: Option<Rc<dyn Fetch>>,
) {
    let generations = app.generations.clone();
    let source = plain_rule_judge_source(PlainRuleJudgeSourceOptions {
        // The active generation's, which each run's pinned judge settings must still match.
        config: Rc::new(move || (&generations.current().snapshot.config).into()),
        // A judge on one of the person's own agents is refused until there is one to ask (`LEFT_OUT`).
        agents: None,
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
