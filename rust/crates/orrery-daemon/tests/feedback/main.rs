//! Feedback triggers in a whole daemon (#1852, #2152; experimental flag `feedback-triggers`): a review on
//! the fake GitHub, through the intake journal, a sealed batch, admission as the trigger principal, an
//! owned root worktree, a scripted edit, verify and the trusted candidate, to publication.
//!
//! `world` is a fake GitHub, a bare git remote, a workspace clone and an enrolled binding. `daemon` is one
//! daemon over its store. From packages/cli/test/feedback-pipeline-fixture.ts and the suites on it.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod acceptance;
mod child;
mod control;
mod daemon;
mod failure_matrix;
mod pipeline;
mod reads;
mod session;
mod world;
