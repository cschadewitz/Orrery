//! Generated from packages/protocol/src/legacy-wire.ts by rust/schema-export. Do not edit.

use orrery_schema::SchemaTable;

/// The release a daemon runs, in `hello` and `operator.discover`.
pub const VERSION_FIELD: &str = "orreryVersion";

/// Its name before the rename: sent beside it and read when it is absent.
pub const LEGACY_VERSION_FIELD: &str = "orcaVersion";

/// `LEGACY_VERSION_SHAPE`
pub static LEGACY_VERSION_SHAPE: SchemaTable = SchemaTable::new(&[("orcaVersion", &super::GRAPH, 627)]);
