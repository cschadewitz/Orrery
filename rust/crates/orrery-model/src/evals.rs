//! Evals (#2463, incubating flag `evals`): what an experiment's journal folds into, beside the
//! generated types of the suite, the trials, the grades and the journal's events.
//!
//! From packages/core/src/model/evals.ts.

use serde::{Deserialize, Serialize};

pub use crate::model_evals::Cost;
use crate::{
    EvalEventExperimentEndedOutcome, EvalGrade, EvalPins, EvalSuite, EvalTrialOutcome, EvalTrialPlan, EvalTrialStatus,
    EvalUsage, MutationActor,
};

orrery_schema::string_enum! {
    /// What a trial counts as in a report. `timed-out` is a fail: the variant had its time. The last
    /// three are never a pass and never a fail, and a report says how many there were.
    pub enum EvalTrialVerdict {
        Pass = "pass",
        Fail = "fail",
        Ungraded = "ungraded",
        NeedsPerson = "needs-person",
        NotRun = "not-run",
    }
}

/// One trial as the journal leaves it: its latest attempt and that attempt's latest grades.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalTrialState {
    pub plan: EvalTrialPlan,
    /// 0 before it has started.
    pub attempt: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Absent while it is waiting or running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<EvalTrialStatus>,
    /// Present exactly when `status` is `finished`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<EvalTrialOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<EvalUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 0 before it was graded.
    pub round: i64,
    pub grades: Vec<EvalGrade>,
}

impl EvalTrialState {
    /// A planned trial that has not started.
    pub fn new(plan: EvalTrialPlan) -> Self {
        Self {
            plan,
            attempt: 0,
            run_id: None,
            started_at: None,
            finished_at: None,
            status: None,
            outcome: None,
            duration_ms: None,
            usage: None,
            reason: None,
            round: 0,
            grades: Vec::new(),
        }
    }
}

/// An experiment folded from its journal: what the runner continues from and a report is made of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentState {
    pub experiment_id: String,
    pub created_at: String,
    pub suite: EvalSuite,
    pub pins: EvalPins,
    /// In plan order.
    pub trials: Vec<EvalTrialState>,
    /// Somebody asked for it to stop. Stays when it has ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelling: Option<ExperimentCancelling>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<ExperimentEnded>,
    /// Everything reported so far, by currency: each attempt of each trial and each round of judging,
    /// so a retried or regraded trial's earlier spending still counts towards `limits.maxCostUsd`.
    pub spent: Vec<Cost>,
    /// The journal's last sequence number.
    pub seq: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExperimentCancelling {
    pub at: String,
    pub actor: MutationActor,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExperimentEnded {
    pub at: String,
    pub outcome: EvalEventExperimentEndedOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
