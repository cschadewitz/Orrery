//! The rows of `dashboard.files` (#2547): what one says of a file together with the rest of it.

use orrery_schema::Function;

pub use crate::generated::dashboard_files::*;

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/dashboard-files.ts#DashboardFileSchema.2",
        "8f3d574145b9685e",
        |row| row.get("omitted").is_none() || (row.get("file").is_none() && row.get("preview").is_none()),
    ),
    Function::is(
        "protocol/src/dashboard-files.ts#DashboardFileSchema",
        "ba2c48332ef2c521",
        |row| row.get("preview").is_none_or(|preview| preview != "text") || row.get("revision").is_some(),
    ),
];
