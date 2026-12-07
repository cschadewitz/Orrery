/**
 * The names of Orrery's own project memory tools (#1398, #1401), apart from the relay that serves
 * them so that the pre-tool hook program can name them without loading the relay.
 */

/** Orrery's project memory server, as agents see it. */
export const ORRERY_MEMORY_SERVER = "orrery-memory";

/**
 * The local tools Orrery itself allows by default, each offered only once the owner opted in to it:
 * project memory search (#1398, `memory.search`), and marks and proposals (#1401,
 * `memory.marks`). Exactly these tools on exactly this server: any other local tool is decided by
 * Orrery's policy like a configured server's, and a rule that asks about or denies one of these still decides it.
 */
export const ORRERY_MEMORY_TOOLS = ["memory_search", "memory_mark", "memory_propose"] as const;
export const ORRERY_MEMORY_SEARCH = { server: ORRERY_MEMORY_SERVER, tool: "memory_search" } as const;

/** Whether `server`/`tool` is one of `ORRERY_MEMORY_TOOLS`. */
export function isOrreryMemoryTool(server: string, tool: string): boolean {
  return server === ORRERY_MEMORY_SERVER && (ORRERY_MEMORY_TOOLS as readonly string[]).includes(tool);
}
