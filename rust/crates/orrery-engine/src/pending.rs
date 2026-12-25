//! What this crate calls in the crates below it that is not ported yet. Each function goes away
//! when its owner's version is there, under the name in its comment.

use orrery_base::Result;
use orrery_run::step::StepContext;

/// What a decision matrix answered.
pub(crate) struct MatrixChoice {
    pub choice: String,
    pub key: String,
    pub decided_by: String,
}

/// `orrery_plan::executors::resolve_matrix_choice` (CORE).
pub(crate) async fn resolve_matrix_choice(
    _ctx: &dyn StepContext,
    _artifact: &str,
    _decision: Option<&str>,
) -> Result<MatrixChoice> {
    todo!("CORE: resolveMatrixChoice")
}
