//! The SQLite metadata backend (#339).

pub mod database;
pub mod legacy_fence;
pub mod schema;

/// The database file of a store on SQLite.
pub const SQLITE_METADATA_FILE: &str = "metadata.sqlite";
