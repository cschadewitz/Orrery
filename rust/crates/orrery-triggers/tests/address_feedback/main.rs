//! Runs of the shipped `address-feedback` workflow with a stand-in agent.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod nodes;
mod publication;
mod run;
mod run_fixture;
mod support;
