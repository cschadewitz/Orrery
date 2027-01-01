//! The daemon's side of hooks (docs/hooks.md, experimental flag `hooks`): the tests of
//! packages/daemon/test/hook*.test.ts that can be asked of the models themselves. What they ask of a
//! whole daemon (its `hello`, its sockets, `--read-only`) is tested with the method table.
//!
//! The trust store opens on Windows only with its native boundary, so these run on Unix.
#![cfg(unix)]

mod acts;
mod harness;
mod reads;
mod refused_audit;
mod trust;
