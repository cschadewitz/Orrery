//! packages/core/test/hooks-*.test.ts, one module for each file. `contract` and `decision` check the
//! contract's functions against what the TypeScript answers; `loaded` has the checks that see more than one
//! file, and the hooks a run uses.

mod config;
mod contract;
mod decision;
mod delivery;
mod http_url;
mod loaded;
mod program_location;
mod schemas;
mod support;
mod tool_handlers;
mod trust_hash;
