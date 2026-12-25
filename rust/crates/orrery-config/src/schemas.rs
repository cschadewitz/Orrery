//! The schemas this crate parses with, in one place until SCHEMA's validator is in.

use orrery_base::Json;
use orrery_js::json as js;
use orrery_model::OrreryConfig;
use orrery_model::permission_types::PermissionPolicyFile;
use orrery_protocol::ConfigValidationError;

/// `OrreryConfigSchema.safeParse(raw)`, whose issues are `validation_errors`'.
///
/// SCHEMA: types and defaults only so far. The refinements and Zod's messages come with the validator.
pub(crate) fn parse_config(raw: &Json) -> Result<OrreryConfig, Vec<ConfigValidationError>> {
    js::from_value(raw.clone()).map_err(|error| {
        vec![ConfigValidationError {
            path: String::new(),
            message: error.to_string(),
        }]
    })
}

/// `WritablePermissionPolicyFileSchema.safeParse(raw)`, whose issues are `validation_errors`'.
pub(crate) fn parse_writable_permissions(raw: &Json) -> Result<PermissionPolicyFile, Vec<ConfigValidationError>> {
    PermissionPolicyFile::safe_parse_writable(raw).map_err(|issues| {
        issues
            .iter()
            .map(|issue| ConfigValidationError {
                path: crate::config_schema::dotted_path(
                    &issue.path.iter().map(|key| path_key(key)).collect::<Vec<_>>(),
                ),
                message: issue.message.clone(),
            })
            .collect()
    })
}

/// GUARDS' stand-in for Zod's issues writes an index as text.
fn path_key(key: &str) -> Json {
    js::array_index(key).map_or_else(|| Json::from(key), Json::from)
}
