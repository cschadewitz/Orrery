//! Feedback triggers in a whole daemon (#1852, #2152; experimental flag `feedback-triggers`): a review on
//! the fake GitHub, through the intake journal, a sealed batch, admission as the trigger principal, an
//! owned root worktree, a scripted edit, verify and the trusted candidate, to publication.
//!
//! `world` is a fake GitHub, a bare git remote, a workspace clone and an enrolled binding. `daemon` is one
//! daemon over its store. From packages/cli/test/feedback-pipeline-fixture.ts and the suites on it.

mod acceptance;
mod child;
mod daemon;
mod failure_matrix;
mod pipeline;
mod reads;
mod session;
mod world;
