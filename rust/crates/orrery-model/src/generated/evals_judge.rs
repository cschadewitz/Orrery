//! Generated from packages/core/src/evals/judge.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;

/// The type of [`EVAL_JUDGE_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvalJudgeLimits {
    pub material_bytes: i64,
    pub answer_chars: i64,
    pub timeout_ms: i64,
}

pub const EVAL_JUDGE_LIMITS: EvalJudgeLimits = EvalJudgeLimits {
    material_bytes: 262_144,
    answer_chars: 20_000,
    timeout_ms: 300_000,
};

orrery_schema::string_enum! {
    pub enum Verdict {
        Pass = "pass",
        Fail = "fail",
        Unsure = "unsure",
    }
}

/// `Reason`
pub static REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 1730);
/// `Score`
pub static SCORE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1731);
/// `Verdict`
pub static VERDICT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1732);
