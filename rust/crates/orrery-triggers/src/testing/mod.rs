//! Test doubles shared by this crate's tests.

pub mod bare_remote;
pub mod fake_github;
pub mod intake;
pub mod lanes;
// Nothing is pushed on Windows (publish/git_publisher.rs), so most of it is not used there.
#[cfg_attr(windows, allow(dead_code))]
pub mod publishing;
pub mod step;
