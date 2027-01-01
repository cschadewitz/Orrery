//! Which metadata backend a store runs on (#339): files, or the SQLite database at
//! `<store>/metadata.sqlite`. The store records it, and only it decides.
//!
//! The choice is part of the store's format marker (`store-format.json`, `store_format` in
//! orrery-store-format): a store switched to SQLite carries [`SQLITE_STORE_FORMAT_EPOCH`] instead of
//! the file format's epoch. That is what keeps one populated workspace from ever being opened by
//! both backends:
//!
//! - an Orrery from before SQLite does not know that epoch, so it refuses the store as newer than
//!   it can open, instead of reading file metadata the switch left behind and has not kept up;
//! - this Orrery's file backend ([`refuse_other_backend`] in [`file_stores`](crate::file_stores))
//!   refuses a store recorded for SQLite, and its SQLite backend refuses a store recorded for files,
//!   unless the caller is a maintenance tool that builds or checks a database beside the files (an
//!   import before the switch, a backup, a verify) and says so;
//! - the only way from files to SQLite is `switch_store_to_sqlite`: an offline, verified backup, an
//!   import, a verify, and only then the marker.
//!
//! Every read here is synchronous, because both backends ask while they open.

use orrery_base::{ErrorCode, Json, OrreryError, Result, json, node_path};
use orrery_js::json as js;
use orrery_sys::fs;

pub const STORE_FORMAT_FILE: &str = "store-format.json";

/// The format of a store whose metadata is in SQLite: the current file format's epoch with the
/// backend named, so that a later change to the file format needs a SQLite epoch of its own too. A
/// test holds it to `{STORE_FORMAT_EPOCH}-sqlite`.
pub const SQLITE_STORE_FORMAT_EPOCH: &str = "operator-journals-v4-sqlite";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoreBackend {
    File,
    Sqlite,
}

impl StoreBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            StoreBackend::File => "file",
            StoreBackend::Sqlite => "sqlite",
        }
    }
}

pub fn backend_of_epoch(epoch: &str) -> StoreBackend {
    if epoch == SQLITE_STORE_FORMAT_EPOCH {
        StoreBackend::Sqlite
    } else {
        StoreBackend::File
    }
}

/// A field of the store's marker that holds text. A marker that is not there, or cannot be read, has
/// none.
fn recorded(dir: &str, field: &str) -> Option<String> {
    let text = fs::sync::read_text(node_path::join(&[dir, STORE_FORMAT_FILE])).ok()?;
    match js::parse(&text).ok()?.get_mut(field)?.take() {
        Json::String(text) => Some(text),
        _ => None,
    }
}

/// The backend the store's marker records, read synchronously; `None` when the store has no readable
/// marker (a fresh store, or one the format gate will judge first).
pub fn recorded_store_backend(dir: &str) -> Option<StoreBackend> {
    recorded(dir, "epoch").map(|epoch| backend_of_epoch(&epoch))
}

/// The id of the database a store on SQLite runs on, as its marker records it (`sqliteId`); the
/// database holds the same id in `store_binding`. `None` when the marker records none.
pub fn recorded_sqlite_binding(dir: &str) -> Option<String> {
    recorded(dir, "sqliteId")
}

/// Fails with `STORE_FORMAT` (`reason: "OTHER_BACKEND"`) when the store records the other backend.
pub fn refuse_other_backend(dir: &str, opening: StoreBackend) -> Result<()> {
    let Some(recorded) = recorded_store_backend(dir).filter(|recorded| *recorded != opening) else {
        return Ok(());
    };
    let message = match recorded {
        StoreBackend::Sqlite => format!(
            "{dir} keeps its metadata in SQLite (metadata.sqlite); the file-backed metadata beside it is no longer current and is not opened."
        ),
        StoreBackend::File => format!(
            "{dir} keeps its metadata in files; its SQLite database is not what the workspace runs on. Switch the store with `orrery store sqlite switch` first."
        ),
    };
    Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(json!({
        "reason": "OTHER_BACKEND",
        "storeDir": dir,
        "recorded": recorded.as_str(),
        "opening": opening.as_str(),
    })))
}
