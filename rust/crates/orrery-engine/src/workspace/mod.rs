//! Workspaces made with git worktrees. The provider trait and the local one are in orrery-run.

pub mod git_worktree;
pub mod owned_root_worktree;

pub use git_worktree::{GitWorktreeProvider, GitWorktreeProviderOptions};
