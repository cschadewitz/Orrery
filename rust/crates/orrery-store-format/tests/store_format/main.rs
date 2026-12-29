//! packages/store/test, one module for each file whose source this crate has.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

#[cfg(unix)]
mod agent_lock_files;
#[macro_use]
#[path = "../../../orrery-store/tests/conformance/mod.rs"]
mod conformance;
mod database_identity;
mod interrupted_start;
#[cfg(unix)]
mod memory_journal_compat;
mod sqlite_checkpoint;
mod sqlite_conformance;
mod sqlite_fixture;
#[cfg(unix)]
mod sqlite_legacy_fence;
mod sqlite_recovery;
mod sqlite_store;
#[cfg(unix)]
mod sqlite_switch_back;
#[cfg(unix)]
mod store_backend;
mod store_dir_migration;
mod store_format;
#[cfg(unix)]
mod store_format_durability;
// These copies are made with `PosixPrivateCopy`, which refuses on Windows. The daemon has another there.
#[cfg(unix)]
mod store_format_fenced;
#[cfg(unix)]
mod store_format_prune;
// As above; what Windows is asked is a stand-in there.
#[cfg(unix)]
mod store_format_windows_slots;
mod support;
#[cfg(unix)]
mod switch_fixture;
