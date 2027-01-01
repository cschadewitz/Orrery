//! The refinement of packages/protocol/src/templates.ts.

use orrery_js::json::Value;

/// `TemplateRenameParamsSchema`: a rename that is not a preview names the review it applies.
pub fn refine_template_rename_params(params: &Value) -> bool {
    params.get("validateOnly") == Some(&Value::Bool(true)) || params.get("reviewToken").is_some()
}
