//! What `serve` gives the daemon to run experiments with (#2474), used only with the `evals` flag on; a
//! `--read-only` daemon reads them. From packages/cli/src/commands/index.ts.

use std::rc::Rc;

use orrery_acp::ask_agent::{EvalJudgeAskOptions, eval_judge_ask};
use orrery_control::evals::EvalsSource;
use orrery_core::evals::EvalPatternProgram;
use orrery_engine::evals::experiment::EvalJudges;
use orrery_run::generation::GenerationMaterial;
use orrery_store::{ExperimentJournalOptions, JsonlExperimentJournal};

use crate::bootstrap::App;
use crate::program::Context;
use crate::session_factory::claude_adapter_program;

/// `pick_up`: whether experiments that had not ended are taken up again by themselves.
pub fn evals_source(context: &Context, app: &App, store_dir: &str, config_dir: &str, pick_up: bool) -> EvalsSource {
    let journal = ExperimentJournalOptions {
        logger: Some(app.logger.clone()),
        ..ExperimentJournalOptions::default()
    };
    EvalsSource {
        orchestrator: app.orchestrator.clone(),
        generations: app.generations.clone(),
        journal: Rc::new(JsonlExperimentJournal::new(store_dir, journal)),
        config_dir: config_dir.to_owned(),
        pick_up,
        judge: judges(context, app),
        patterns: orrery_sys::process::exec_path().map(EvalPatternProgram::own),
        tick_ms: None,
    }
}

/// Asks the agent that the experiment's own configuration names.
fn judges(context: &Context, app: &App) -> EvalJudges {
    let (logger, claude) = (
        app.logger.clone(),
        context.launch.host.as_ref().map(claude_adapter_program),
    );
    Rc::new(move |material: Rc<GenerationMaterial>| {
        eval_judge_ask(EvalJudgeAskOptions {
            resolve_agent: Rc::new(move |selector| Ok((*material.agents.resolve(selector)?.agent).clone())),
            claude_adapter: claude.clone(),
            logger: logger.clone(),
        })
    })
}
