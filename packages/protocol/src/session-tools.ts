/**
 * Session toolsets (#1855; experimental flag `peer-collaboration` for the `peers` toolset): what a
 * stdio MCP server launched beside an agent (`orrery mcp --toolset <name>`) may ask the daemon,
 * authenticated by a short-lived session capability token and nothing else.
 *
 * A session token is not a principal credential. It is bound to one subject (a peer participant
 * at one generation, say) and one toolset, and the daemon takes it only on `SESSION_RPC_PATH`, a
 * path apart from `/rpc`, from a loopback peer, for the methods of its toolset: every other use is
 * refused exactly as an unknown token. The daemon keeps only the token's digest.
 *
 * Methods: `session.tools.list` (the toolset's tools as its subject may use them now) and each
 * toolset's own call method, listed in `SESSION_TOOLSETS`. Shapes only; no `hello.methods` entry,
 * since no operator client ever calls them.
 */
import { z } from "zod";
import { PEERS_TOOL_CALL_METHOD } from "./peers.js";

/** The daemon path session tokens are taken on, and the only one. */
export const SESSION_RPC_PATH = "/session-rpc";
/** The environment variable that hands a session token's secret to the stdio server. */
export const SESSION_TOKEN_ENV = "ORRERY_SESSION_TOKEN";
/** Instead of `SESSION_TOKEN_ENV`: an inherited file descriptor to read the secret from, once. */
export const SESSION_TOKEN_FD_ENV = "ORRERY_SESSION_TOKEN_FD";
/** The daemon endpoint the stdio server calls (loopback only). */
export const SESSION_DAEMON_URL_ENV = "ORRERY_DAEMON_URL";
/** Every session token's secret starts with this, so it is never mistaken for a principal credential. */
export const SESSION_TOKEN_PREFIX = "orsess1";

/** `session.tools.list`: the toolset's tools, as the token's subject may use them now. */
export const SESSION_TOOLS_LIST_METHOD = "session.tools.list";

/** The toolsets, by `--toolset` name: the subject kind a token must name and the call method. */
export const SESSION_TOOLSETS = {
  peers: { subjectKind: "peer-participant", callMethod: PEERS_TOOL_CALL_METHOD },
} as const satisfies Record<string, { subjectKind: string; callMethod: string }>;
export type SessionToolsetName = keyof typeof SESSION_TOOLSETS;
export const SESSION_TOOLSET_NAMES = Object.keys(SESSION_TOOLSETS) as SessionToolsetName[];

export function isSessionToolsetName(name: string): name is SessionToolsetName {
  return Object.hasOwn(SESSION_TOOLSETS, name);
}

export const SessionToolDefinitionSchema = z.object({
  name: z.string().min(1).max(64),
  description: z.string().max(2_000),
  inputSchema: z.record(z.string(), z.unknown()),
});
export const SessionToolsListParamsSchema = z.object({}).strict();
export const SessionToolsListResultSchema = z.object({ tools: z.array(SessionToolDefinitionSchema).max(64) });

/**
 * A toolset's call: one tool, its arguments and the stdio server's id for the call. Each
 * toolset's own params schema may narrow it (`PeersToolCallParamsSchema`).
 */
export const SessionToolCallParamsSchema = z
  .object({
    tool: z.string().min(1).max(64),
    callId: z.string().min(1).max(200),
    arguments: z.record(z.string(), z.unknown()),
  })
  .strict();
/** The tool result as text (JSON, or a fixed refusal), and whether it is a tool error. */
export const SessionToolCallResultSchema = z.object({ text: z.string(), isError: z.boolean() });

export type SessionToolDefinition = z.infer<typeof SessionToolDefinitionSchema>;
export type SessionToolsListResult = z.infer<typeof SessionToolsListResultSchema>;
export type SessionToolCallParams = z.infer<typeof SessionToolCallParamsSchema>;
export type SessionToolCallResult = z.infer<typeof SessionToolCallResultSchema>;
