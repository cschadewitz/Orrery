//! `assess_recovery` (#357): the eligibility rules of core/test/recovery.test.ts, compared with the
//! TypeScript's answers.

use orrery_js::json::{stringify, to_value};
use orrery_model::recovery::{
    GenerationFact, RecoveryFacts, RecoveryRunFacts, RevisionFact, assess_recovery, file_restore_refusal,
    may_have_acted,
};
use orrery_model::{RecoveryBlocker, RecoveryUnverified, RunState};
use orrery_vectors::Answer;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunFacts {
    state: RunState,
    workflow_stored: bool,
    workflow_readable: bool,
    execution_inputs_available: bool,
    revision: String,
    generation: String,
    leased: bool,
    missing: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Facts {
    #[serde(flatten)]
    run: RunFacts,
    creator_principal_id: Option<String>,
    principal_id: Option<String>,
    #[serde(default)]
    resume_ancestors: Vec<RunFacts>,
    #[serde(default)]
    resume_descendants: Vec<RunFacts>,
    #[serde(default)]
    artifacts_hidden: bool,
    checkpoint: Option<String>,
    current_workflow_version: Option<String>,
    current_config_generation: Option<String>,
}

fn run_facts(run: RunFacts) -> RecoveryRunFacts {
    RecoveryRunFacts {
        state: run.state,
        workflow_stored: run.workflow_stored,
        workflow_readable: run.workflow_readable,
        revision: match run.revision.as_str() {
            "matches" => RevisionFact::Matches,
            "mismatch" => RevisionFact::Mismatch,
            "not-recorded" => RevisionFact::NotRecorded,
            other => panic!("{other}"),
        },
        generation: match run.generation.as_str() {
            "present" => GenerationFact::Present,
            "missing" => GenerationFact::Missing,
            "unreadable" => GenerationFact::Unreadable,
            "not-recorded" => GenerationFact::NotRecorded,
            other => panic!("{other}"),
        },
        execution_inputs_available: run.execution_inputs_available,
        leased: run.leased,
    }
}

#[test]
fn assesses_every_way_back_as_the_typescript_does() {
    orrery_vectors::load("model/recovery.assess").check(|case| {
        let mut input: Facts = case.input();
        let missing = std::mem::take(&mut input.run.missing);
        let assessment = assess_recovery(&RecoveryFacts {
            creator_principal_id: input.creator_principal_id,
            principal_id: input.principal_id,
            resume_ancestors: input.resume_ancestors.into_iter().map(run_facts).collect(),
            resume_descendants: input.resume_descendants.into_iter().map(run_facts).collect(),
            artifacts_hidden: input.artifacts_hidden,
            checkpoint: input.checkpoint,
            current_workflow_version: input.current_workflow_version,
            current_config_generation: input.current_config_generation,
            ..RecoveryFacts::new(
                run_facts(input.run),
                Box::new(move |id| !missing.iter().any(|gone| gone == id)),
            )
        });
        match assessment {
            Ok(assessment) => Answer::json(&assessment),
            Err(error) => {
                let details = error.details().map(|details| stringify(&to_value(details)));
                Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
            }
        }
    });
}

#[derive(Deserialize)]
struct Restore {
    state: RunState,
    id: String,
}

#[test]
fn says_why_files_cannot_be_restored() {
    orrery_vectors::load("model/recovery.restore").check(|case| {
        let input: Restore = case.input();
        let step = &input.state.steps[&input.id];
        Answer::json(&(file_restore_refusal(&input.state, step), may_have_acted(step)))
    });
}

#[test]
fn every_blocker_has_an_operator_sentence() {
    for blocker in RecoveryBlocker::ALL {
        assert!(blocker.text().ends_with('.'), "{blocker}");
    }
    for unverified in RecoveryUnverified::ALL {
        assert!(unverified.text().ends_with('.'), "{unverified}");
    }
}
