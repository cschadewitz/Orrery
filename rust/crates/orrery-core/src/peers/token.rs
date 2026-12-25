//! The participant capability token (#1855, ADR 0013 "The stdio shim"): what lets a stdio MCP
//! server launched beside an ACP agent that cannot take Orrery's tools over ACP make that
//! participant's five peer tool calls and nothing else. The daemon's session tokens implement it.

/// The environment variable that hands the shim its token's secret.
pub const PEER_TOKEN_ENV: &str = "ORRERY_SESSION_TOKEN";
/// Instead of `PEER_TOKEN_ENV`: the number of an inherited file descriptor to read the secret from, once.
pub const PEER_TOKEN_FD_ENV: &str = "ORRERY_SESSION_TOKEN_FD";
/// How long one token lives before it must be renewed.
pub const PEER_TOKEN_TTL_MS: i64 = 10 * 60_000;
/// What a token may do: the five peer tool calls, nothing else.
pub const PEER_TOKEN_SCOPE: &str = "peer-tools";
