//! Generated from packages/core/src/evals/prompt.ts by rust/schema-export. Do not edit.

/// The kind of a prompt's result when its template does not name one.
pub const EVAL_PROMPT_RESULT: &str = "result";

/// The step that records what a case gives, before the prompt's. Only this workflow may use it.
pub const EVAL_GIVEN_NODE: &str = "custom:eval-given";

/// The launch var a case's artifacts travel in, for that step to read. No case may set it itself.
pub const EVAL_GIVEN_VAR: &str = "orreryEvalArtifacts";
