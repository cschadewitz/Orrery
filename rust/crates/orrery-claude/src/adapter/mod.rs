//! The Claude Agent SDK, held by a Node process of ours and reached over its stdio.
//!
//! `packages/agents/src/claude-sdk-adapter.ts` is the other half, and its module comment is the
//! protocol. The types here stand where the TypeScript driver used the SDK's own: `query`,
//! `prewarm`, `Query`, `SpareProcess` and the callbacks in its `Options`.

mod client;
pub mod frames;
mod options;
mod relay;

pub use client::{Query, QueryEvent, SpareProcess, prewarm, query};
pub use options::{
    CanUseTool, Claim, ClaimOptions, ClaudeAdapterProgram, HookCallback, HookMatcher, Hooks, McpError, OnUserDialog,
    SdkError, SdkMcpServer, SdkMcpTools, SdkOptions,
};
