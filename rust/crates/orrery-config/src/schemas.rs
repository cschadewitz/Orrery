//! The schemas this crate parses with, and their issues as the wire has them.

use orrery_base::Json;
use orrery_js::json as js;
use orrery_model::{OrreryConfig, PermissionPolicyFile, WRITABLE_PERMISSION_POLICY_FILE_SCHEMA};
use orrery_protocol::ConfigValidationError;
use orrery_schema::{Parse, ZodError};

/// `OrreryConfigSchema.safeParse(raw)`, whose issues are `validation_errors`'.
pub(crate) fn parse_config(raw: &Json) -> Result<OrreryConfig, Vec<ConfigValidationError>> {
    OrreryConfig::parse(raw).map_err(validation_errors)
}

/// `WritablePermissionPolicyFileSchema.safeParse(raw)`, whose issues are `validation_errors`'.
pub(crate) fn parse_writable_permissions(raw: &Json) -> Result<PermissionPolicyFile, Vec<ConfigValidationError>> {
    WRITABLE_PERMISSION_POLICY_FILE_SCHEMA
        .read(raw)
        .map_err(validation_errors)
}

/// `validationErrors`: each issue by its dotted path.
fn validation_errors(error: ZodError) -> Vec<ConfigValidationError> {
    error
        .issues
        .into_iter()
        .map(|issue| ConfigValidationError {
            path: crate::config_schema::dotted_path(&issue.path.iter().map(js::to_value).collect::<Vec<_>>()),
            message: issue.message,
        })
        .collect()
}
