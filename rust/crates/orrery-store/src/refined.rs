//! What a record's type cannot say, checked with its schema's own rule.

use orrery_base::{Json, OrreryError, Result};
use orrery_js::json;
use orrery_model::js::RefineCtx;
use serde::Serialize;

pub(crate) type Refine = fn(&Json, &mut RefineCtx);

/// The paths of what `refine` finds wrong with `record`.
pub(crate) fn issues<T: Serialize>(record: &T, refine: Refine) -> Vec<String> {
    let mut ctx = RefineCtx::default();
    refine(&json::to_value(record), &mut ctx);
    ctx.issues.into_iter().map(|(path, _)| path.join(".")).collect()
}

/// `schema.parse(record)` of a value the program made.
pub(crate) fn refined<T: Serialize>(record: T, refine: Refine) -> Result<T> {
    let mut ctx = RefineCtx::default();
    refine(&json::to_value(&record), &mut ctx);
    let Some((path, message)) = ctx.issues.first() else {
        return Ok(record);
    };
    Err(OrreryError::plain(format!("{}: {message}", path.join("."))))
}
