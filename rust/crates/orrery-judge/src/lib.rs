//! The plain-rule judge: providers, budget, evaluation and grants.
//!
//! Piece: CLAUDE. See rust/PORTING.md.

pub mod connection;
pub mod https_sender;
pub mod judge_budget;
pub mod plain_rule;
pub mod plain_rule_agent;
pub mod plain_rule_connection;
mod plain_rule_grant;
pub mod plain_rule_providers;
pub mod secret_credentials;
