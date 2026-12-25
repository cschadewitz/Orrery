//! A generated schema as the params of a daemon method.

use orrery_auth::stand_in::{ParamsSchema, ZodError};
use orrery_base::Json;
use orrery_js::json::to_value;
use orrery_schema::Schema;

pub(crate) fn params(schema: &'static Schema) -> impl ParamsSchema {
    move |value: &Json| {
        schema.safe_parse(value).map_err(|error| ZodError {
            issues: error.issues.iter().map(to_value).collect(),
        })
    }
}
