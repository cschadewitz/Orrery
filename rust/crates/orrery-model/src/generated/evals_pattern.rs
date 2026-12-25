//! Generated from packages/core/src/evals/pattern.ts by rust/schema-export. Do not edit.

/// The type of [`EVAL_PATTERN_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvalPatternLimits {
    pub timeout_ms: i64,
    pub total_ms: i64,
    pub tests: i64,
    pub chars: i64,
}

pub const EVAL_PATTERN_LIMITS: EvalPatternLimits = EvalPatternLimits {
    timeout_ms: 2_000,
    total_ms: 5_000,
    tests: 100,
    chars: 33_554_432,
};
