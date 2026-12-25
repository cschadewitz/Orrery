//! Generated from packages/core/src/memory/search.ts by rust/schema-export. Do not edit.

/// The default and largest number of results one search returns.
pub const MEMORY_SEARCH_LIMIT: i64 = 8;

pub const MEMORY_SEARCH_MAX_LIMIT: i64 = 20;

/// The most text one search returns, header included.
pub const MEMORY_SEARCH_MAX_CHARS: i64 = 4_000;

/// The longest query that is read; the rest is ignored.
pub const MEMORY_SEARCH_MAX_QUERY_CHARS: i64 = 500;
