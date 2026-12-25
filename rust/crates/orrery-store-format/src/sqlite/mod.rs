//! The SQLite metadata backend (#339).

use orrery_base::{OrreryError, Result};
use orrery_schema::Parse;

pub mod artifacts;
pub mod database;
pub mod documents;
pub mod events;
pub mod export;
pub mod journal;
pub mod legacy_fence;
pub mod maintenance;
pub mod schema;
pub mod stores;
pub mod unit_of_work;

/// `Schema.parse(JSON.parse(body))`
fn parse_body<T: Parse>(body: &str) -> Result<T> {
    let value = orrery_js::json::parse(body).map_err(OrreryError::foreign)?;
    Ok(T::parse(&value)?)
}
