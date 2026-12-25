//! packages/store/test, one module for each file whose source this crate has.

mod store_dir_migration;
mod store_format;
#[cfg(unix)]
mod store_format_durability;
mod store_format_fenced;
#[cfg(unix)]
mod store_format_prune;
mod store_format_windows_slots;
mod support;
