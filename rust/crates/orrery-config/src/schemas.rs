//! The schemas this crate parses with, in one place until SCHEMA's validator is in.

use orrery_base::Json;
use orrery_model::OrreryConfig;
use orrery_protocol::ConfigValidationError;

/// `OrreryConfigSchema.safeParse(raw)`, whose issues are `validation_errors`'.
pub(crate) fn parse_config(_raw: &Json) -> Result<OrreryConfig, Vec<ConfigValidationError>> {
    todo!("SCHEMA: OrreryConfigSchema")
}

/// `WritablePermissionPolicyFileSchema.safeParse(raw)`, whose issues are `validation_errors`'.
pub(crate) fn parse_writable_permissions(
    _raw: &Json,
) -> Result<orrery_model::permission_types::PermissionPolicyFile, Vec<ConfigValidationError>> {
    todo!("SCHEMA: WritablePermissionPolicyFileSchema")
}
