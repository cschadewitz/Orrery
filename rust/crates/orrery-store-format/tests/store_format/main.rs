//! packages/store/test, one module for each file whose source this crate has.

#[macro_use]
#[path = "../../../orrery-store/tests/conformance/mod.rs"]
mod conformance;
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
mod store_format_fenced;
#[cfg(unix)]
mod store_format_prune;
mod store_format_windows_slots;
mod support;
#[cfg(unix)]
mod switch_fixture;
