//! Store format marker, carryover, conversion, the SQLite backend, backup and recovery inventory.
//!
//! Piece: STORAGE. See rust/PORTING.md.

pub mod backup_archive;
pub mod sqlite;
pub mod store_dir_migration;
pub mod store_format;
pub mod store_format_carryover;
pub mod store_format_lock;
pub mod store_format_switch;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod store_dir_migration;
pub mod store_format_lock;

pub mod refinements;
