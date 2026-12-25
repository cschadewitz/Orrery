//! Who is writing a store right now, so a change of who owns its metadata can be made with none of
//! them running (#339).
//!
//! The format lock (`.store-format.lock`) serializes opening and stamping a store, but a writer holds
//! it only while it opens: an idle daemon, or a CLI command between two writes, holds a file-backed
//! store without it. So every writer from this Orrery on also *registers* for as long as it has the
//! store open, and a switch of the metadata backend says it is starting before it looks:
//!
//! - a writer publishes an entry in `<store>/.store-writers/` (an atomic rename), then reads
//!   `<store>/.store-switch.json`; if a live switch is under way it withdraws and is refused
//!   (`STORE_FORMAT`, `reason: "SWITCHING"`);
//! - a switch publishes `.store-switch.json`, then lists the entries, and is refused (`BUSY`) while
//!   any entry belongs to a live process, or to a process on another host it cannot check. It keeps
//!   the file until its marker is written.
//!
//! Each side writes before it reads the other's, so at least one of them sees the other: a writer
//! that registered first is seen by the switch, and one that registers later sees the switch (or,
//! once it is over, a store whose marker names the other backend, which both backends refuse).
//!
//! Only a dead process's entry or switch is ignored: same host, and the process is gone. A writer
//! never removes a switch's file; the next switch replaces a dead one (or
//! [`clear_dead_store_switch`], under the format lock). Writers from before this registry cannot take
//! part: a switched store keeps them out with the legacy fence (`sqlite::legacy_fence` in
//! orrery-store-format) instead.

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json, node_path};
use orrery_js::{date, json as js, string};
use orrery_sys::fs::{RmOptions, WriteOptions, sync};
use orrery_sys::{SysResult, crypto, os, process};
use serde::Serialize;

pub const STORE_WRITERS_DIR: &str = ".store-writers";
pub const STORE_SWITCH_FILE: &str = ".store-switch.json";

/// What a writer or a switch records about itself.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreWriterEntry {
    /// A number, but whatever number the file holds.
    pub pid: Json,
    pub host: String,
    pub app_version: String,
    /// What the process opened the store for, for the refusal message: "daemon", "import", ...
    pub purpose: String,
    pub since: String,
}

impl StoreWriterEntry {
    fn this_process(app_version: &str, purpose: &str) -> Self {
        StoreWriterEntry {
            pid: process::pid().into(),
            host: os::hostname(),
            app_version: app_version.to_owned(),
            purpose: purpose.to_owned(),
            since: date::now_iso(),
        }
    }

    fn unknown(purpose: &str) -> Self {
        StoreWriterEntry {
            pid: (-1).into(),
            host: "unknown".to_owned(),
            app_version: "?".to_owned(),
            purpose: purpose.to_owned(),
            since: "?".to_owned(),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let value = js::parse(text).ok()?;
        let fields = value.as_object()?;
        let pid = fields.get("pid").filter(|pid| pid.is_number())?.clone();
        Some(StoreWriterEntry {
            pid,
            host: fields.get("host")?.as_str()?.to_owned(),
            app_version: shown(fields, "appVersion"),
            purpose: shown(fields, "purpose"),
            since: shown(fields, "since"),
        })
    }

    /// False only when the process is provably gone: same host, and no such process.
    pub fn alive(&self) -> bool {
        // A number that is no process's: `kill` refuses it, and so does the TypeScript's.
        self.host != os::hostname() || self.pid.as_i64().is_some_and(process::alive)
    }
}

/// `String(value ?? "?")`.
fn shown(fields: &JsonObject, name: &str) -> String {
    match fields.get(name) {
        None | Some(Json::Null) => "?".to_owned(),
        Some(Json::String(text)) => text.clone(),
        Some(value @ (Json::Bool(_) | Json::Number(_))) => js::stringify(value),
        Some(Json::Array(_) | Json::Object(_)) => "[object Object]".to_owned(),
    }
}

enum Found {
    Nothing,
    Unreadable,
    Entry(StoreWriterEntry),
}

fn read_entry(path: &str) -> Found {
    match sync::read_text(path) {
        Ok(text) => StoreWriterEntry::parse(&text).map_or(Found::Unreadable, Found::Entry),
        Err(error) if error.is("ENOENT") => Found::Nothing,
        Err(_) => Found::Unreadable,
    }
}

fn publish(dir: &str, name: &str, entry: &StoreWriterEntry) -> SysResult<String> {
    let path = node_path::join(&[dir, name]);
    let tmp = format!("{path}.{}.tmp", crypto::random_uuid());
    sync::write_file_with(&tmp, js::stringify(entry) + "\n", WriteOptions::new_file(0o600))?;
    sync::rename(&tmp, &path)?;
    Ok(path)
}

/// The registrations of this process, which go when it ends.
static HELD: Mutex<Option<BTreeSet<String>>> = Mutex::new(None);

fn held() -> MutexGuard<'static, Option<BTreeSet<String>>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

fn withdraw_all() {
    for path in std::mem::take(&mut *held()).into_iter().flatten() {
        // Gone already; a dead process's entry is ignored anyway.
        let _ = sync::unlink(path);
    }
}

/// This process's registration as a writer. It stays until [`release`](StoreWriterHold::release) or
/// the end of the process ([`process::exit`]): dropping the value withdraws nothing.
#[derive(Debug)]
#[must_use = "the registration stays until it is released"]
pub struct StoreWriterHold {
    path: String,
}

impl StoreWriterHold {
    /// Withdraw the registration. Idempotent.
    pub fn release(&self) -> Result<()> {
        if held().as_mut().is_some_and(|held| held.remove(&self.path)) {
            sync::rm(&self.path, RmOptions::force())?;
        }
        Ok(())
    }
}

/// The switch under way on this store, when its process is not provably gone.
pub fn active_store_switch(store_dir: &str) -> Option<StoreWriterEntry> {
    match read_entry(&node_path::join(&[store_dir, STORE_SWITCH_FILE])) {
        Found::Nothing => None,
        // A switch whose owner cannot be checked, so it is honoured.
        Found::Unreadable => Some(StoreWriterEntry::unknown("switch")),
        Found::Entry(entry) => entry.alive().then_some(entry),
    }
}

/// Register this process as a writer of `store_dir` until [`StoreWriterHold::release`] or exit. Fails
/// with `STORE_FORMAT` (`reason: "SWITCHING"`) while a live switch is under way.
pub fn hold_store_writer(store_dir: &str, app_version: &str, purpose: &str) -> Result<StoreWriterHold> {
    let dir = node_path::join(&[store_dir, STORE_WRITERS_DIR]);
    sync::mkdir_all_mode(&dir, 0o700)?;
    let name = format!("{}.{}.json", process::pid(), crypto::random_uuid());
    let path = publish(&dir, &name, &StoreWriterEntry::this_process(app_version, purpose))?;
    {
        let mut held = held();
        if held.is_none() {
            process::on_exit(withdraw_all);
        }
        held.get_or_insert_default().insert(path.clone());
    }
    let hold = StoreWriterHold { path };
    if let Some(active) = active_store_switch(store_dir) {
        hold.release()?;
        return Err(OrreryError::new(
            ErrorCode::StoreFormat,
            format!(
                "{store_dir} is being switched to SQLite metadata by process {} on {}; start again once it is done.",
                js::stringify(&active.pid),
                active.host
            ),
        )
        .with_details(json!({
            "reason": "SWITCHING",
            "storeDir": store_dir,
            "switchPid": active.pid,
            "switchHost": active.host,
        })));
    }
    Ok(hold)
}

/// Every registered writer of `store_dir` that is not provably gone; dead entries are removed.
pub fn live_store_writers(store_dir: &str) -> Result<Vec<StoreWriterEntry>> {
    let dir = node_path::join(&[store_dir, STORE_WRITERS_DIR]);
    let mut names = match sync::readdir(&dir) {
        Ok(names) => names,
        Err(error) if error.is("ENOENT") => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    names.sort_by(|a, b| string::compare(a, b));
    let mut live = Vec::new();
    for name in names {
        // A registration is published by rename: a `.tmp` is one not published yet, whose writer
        // reads the switch's file next.
        if !name.ends_with(".json") {
            continue;
        }
        let path = node_path::join(&[&dir, &name]);
        match read_entry(&path) {
            Found::Nothing => {}
            Found::Unreadable => live.push(StoreWriterEntry::unknown(&name)),
            Found::Entry(entry) if entry.alive() => live.push(entry),
            Found::Entry(_) => sync::rm(&path, RmOptions::force())?,
        }
    }
    Ok(live)
}

/// A switch that has been announced.
#[derive(Debug)]
#[must_use = "writers are refused until the switch ends"]
pub struct StoreSwitch {
    path: String,
}

impl StoreSwitch {
    pub fn end(&self) -> Result<()> {
        Ok(sync::rm(&self.path, RmOptions::force())?)
    }
}

/// Announce a switch of `store_dir`: from now until [`StoreSwitch::end`], writers from this Orrery
/// refuse to register. The caller holds the format lock, so a file left here is a dead switch's.
pub fn begin_store_switch(store_dir: &str, app_version: &str) -> Result<StoreSwitch> {
    let entry = StoreWriterEntry::this_process(app_version, "switch");
    let path = publish(store_dir, STORE_SWITCH_FILE, &entry)?;
    Ok(StoreSwitch { path })
}

/// Remove a switch announcement whose process is provably gone (a switch that was killed). Only under
/// the format lock, which every switch holds while its announcement stands.
pub fn clear_dead_store_switch(store_dir: &str) -> Result<()> {
    let path = node_path::join(&[store_dir, STORE_SWITCH_FILE]);
    if let Found::Entry(entry) = read_entry(&path)
        && !entry.alive()
    {
        sync::rm(&path, RmOptions::force())?;
    }
    Ok(())
}
