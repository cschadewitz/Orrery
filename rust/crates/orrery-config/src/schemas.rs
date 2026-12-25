//! The two documents, read with their schemas.

use orrery_base::Json;
use orrery_model::permission_types::{Issue, PermissionPolicyFile};
use orrery_model::{ORRERY_CONFIG_SCHEMA, OrreryConfig, WRITABLE_PERMISSION_POLICY_FILE_SCHEMA};
use orrery_protocol::ConfigValidationError;
use orrery_schema::ZodError;

use crate::config_schema::dotted_path;

/// `OrreryConfigSchema.safeParse(raw)`, whose issues are `validation_errors`'.
pub(crate) fn parse_config(raw: &Json) -> Result<OrreryConfig, Vec<ConfigValidationError>> {
    ORRERY_CONFIG_SCHEMA
        .read(raw)
        .map_err(|error| validation_errors(&error))
}

/// `WritablePermissionPolicyFileSchema.safeParse(raw)`, whose issues are `validation_errors`'.
pub(crate) fn parse_writable_permissions(raw: &Json) -> Result<PermissionPolicyFile, Vec<ConfigValidationError>> {
    let checked = WRITABLE_PERMISSION_POLICY_FILE_SCHEMA.safe_parse(raw);
    checked.map_err(|error| validation_errors(&error))?;
    // The type that the permission check reads. It has checks of its own, which ask for no more.
    PermissionPolicyFile::safe_parse_writable(raw).map_err(|issues| {
        let error = |issue: Issue| ConfigValidationError {
            path: issue.path.join("."),
            message: issue.message,
        };
        issues.into_iter().map(error).collect()
    })
}

/// Each issue at the place a form shows it.
fn validation_errors(error: &ZodError) -> Vec<ConfigValidationError> {
    error
        .issues
        .iter()
        .map(|issue| ConfigValidationError {
            path: dotted_path(&issue.path),
            message: issue.message.clone(),
        })
        .collect()
}
