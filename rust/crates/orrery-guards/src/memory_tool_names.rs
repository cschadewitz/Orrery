//! The names of Orrery's own project memory tools (#1398, #1401), apart from the relay that serves
//! them so that the pre-tool hook program can name them without the relay.

/// Orrery's project memory server, as agents see it.
pub const ORRERY_MEMORY_SERVER: &str = "orrery-memory";

/// The tool of `ORRERY_MEMORY_SERVER` that searches.
pub const ORRERY_MEMORY_SEARCH_TOOL: &str = "memory_search";

/// The local tools Orrery itself allows by default, each offered only once the owner opted in to it:
/// project memory search (#1398, `memory.search`), and marks and proposals (#1401, `memory.marks`).
/// Exactly these tools on exactly this server: any other local tool is decided by Orrery's policy
/// like a configured server's, and a rule that asks about or denies one of these still decides it.
pub const ORRERY_MEMORY_TOOLS: [&str; 3] = [ORRERY_MEMORY_SEARCH_TOOL, "memory_mark", "memory_propose"];

/// Whether `server`/`tool` is one of [`ORRERY_MEMORY_TOOLS`].
pub fn is_orrery_memory_tool(server: &str, tool: &str) -> bool {
    server == ORRERY_MEMORY_SERVER && ORRERY_MEMORY_TOOLS.contains(&tool)
}
