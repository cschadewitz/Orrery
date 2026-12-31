//! The Agent Client Protocol's shapes, as the TypeScript SDK (`@agentclientprotocol/sdk` 2.16.0)
//! gives them to Orrery.
//!
//! Piece: ACP.
//!
//! Not every shape is a plain struct. A tool call is stored in the event log as the agent, or the
//! route that built it, wrote it (`context.toolCall` of a permission request, and the JSON text of
//! an update's result), so its key order and its explicit `null`s are kept. Those shapes
//! ([`ToolCallUpdate`], [`ToolCallContent`]) are ordered JSON objects with typed readers. The rest
//! are read into typed values and are structs.
//!
//! What an agent sends is checked and normalized before it becomes one of these, in
//! `orrery-acp`'s `sdk` module, the way the SDK's Zod schemas do it: unknown fields are dropped,
//! `_meta` is kept, and a malformed optional field reads as absent. The `Deserialize`
//! implementations here do the same for optional fields, because the SDK hands over the answers
//! to Orrery's own requests unchecked.

mod config_option;
mod content;
mod error;
mod lossy;
mod nd_json;
mod permission;
mod session;
pub mod stream;
mod tool_call;
mod update;

pub use config_option::*;
pub use content::*;
pub use error::*;
pub use nd_json::protocol_error_response;
pub use permission::*;
pub use session::*;
pub use stream::*;
pub use tool_call::*;
pub use update::*;

/// `_meta`: extension data, kept as it was sent.
pub type Meta = serde_json::Map<String, serde_json::Value>;

/// The protocol version Orrery speaks (`PROTOCOL_VERSION` in the SDK).
pub const PROTOCOL_VERSION: u32 = 1;

/// The method names Orrery uses (`methods` in the SDK).
pub mod methods {
    /// Requests and notifications the client sends.
    pub mod agent {
        pub const INITIALIZE: &str = "initialize";
        pub const SESSION_NEW: &str = "session/new";
        pub const SESSION_LOAD: &str = "session/load";
        pub const SESSION_PROMPT: &str = "session/prompt";
        pub const SESSION_CANCEL: &str = "session/cancel";
        pub const SESSION_SET_CONFIG_OPTION: &str = "session/set_config_option";
        pub const SESSION_SET_MODE: &str = "session/set_mode";
        pub const SESSION_LIST: &str = "session/list";
        pub const SESSION_CLOSE: &str = "session/close";
    }
    /// Requests and notifications the agent sends.
    pub mod client {
        pub const SESSION_UPDATE: &str = "session/update";
        pub const SESSION_REQUEST_PERMISSION: &str = "session/request_permission";
        pub const FS_READ_TEXT_FILE: &str = "fs/read_text_file";
        pub const FS_WRITE_TEXT_FILE: &str = "fs/write_text_file";
        pub const ELICITATION_CREATE: &str = "elicitation/create";
    }
    /// Either side cancels a request it sent.
    pub const CANCEL_REQUEST: &str = "$/cancel_request";
    /// A message of an MCP server served over the ACP connection.
    pub const MCP_MESSAGE: &str = "mcp/message";
}
