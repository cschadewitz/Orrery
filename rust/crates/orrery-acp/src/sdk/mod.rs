//! The client half of the Agent Client Protocol SDK (`@agentclientprotocol/sdk` 2.16.0), as far as
//! Orrery uses it: a JSON-RPC connection over a stream of messages, and the checks on what an agent
//! sends. The shapes are in `orrery_contracts::acp`.

pub mod connection;
pub mod schemas;
mod validate;
