/**
 * Playbook for the scripted agent: what to write for each artifact kind it is
 * asked to deliver. Entries are consumed in order per kind across prompts (the
 * last one repeats), which lets a test model "reviewer asks for changes, then
 * approves" without any LLM.
 */
import { ORRERY_PEERS_SERVER } from "@orrery/agents";
import { PeerPresenceSchema, SessionConfigOptionSchema } from "@orrery/core";
import { z } from "zod";

/**
 * One MCP tool call the agent makes over MCP over ACP (#1853, #376): to a server Orrery declared
 * for the session (`{ type: "acp" }` in `session/new`), by name. The agent advertises MCP over ACP
 * only when the playbook says `mcpOverAcp` (or `ORRERY_MCP_OVER_ACP=1`). Each call is appended to
 * the prompt log as `{ sessionId, turn, mcpCall }`. By default only safe metadata is logged (server,
 * tool, argument names, the outcome and the answer's size); the arguments and the answer's text,
 * JSON or error are logged only with `mcpTrace: "full"`, for tests whose values are all synthetic.
 *
 * Placeholders in string arguments:
 * - `{peer:<label>}`: the id of the peer with that label in the last `peers_list` answer;
 * - `"{received}"` as a whole array item or value: the message ids of the last `inbox_read` answer;
 * - `"{receipt}"` as a whole value: the last `inbox_read` answer's receipt, for `inbox_ack`;
 * - `{var:NAME}`: the playbook's own `vars.NAME`: synthetic test values, never the process's
 *   environment, so a fixture beside credential-bearing sessions cannot read or log them.
 */
export const McpCallSchema = z.object({
  /** The declared server's name. Default: Orrery's peer server. */
  server: z.string().default(ORRERY_PEERS_SERVER),
  tool: z.string(),
  arguments: z.record(z.string(), z.unknown()).default({}),
  /**
   * When this call fails: in a deliverable's `mcpCalls`, stop the calls and the deliverable; in
   * `turnCalls`, stop the calls and end the turn before any deliverable is written.
   */
  stopOnError: z.boolean().default(false),
  /**
   * For `peers_list`: repeat the call (every 100 ms, for up to 30 s) until a peer with this label is
   * in its answer, so a test does not depend on which of two parallel sessions registered first.
   * The last answer is the one logged.
   */
  untilPeer: z.string().optional(),
  /**
   * With `untilPeer`: repeat until that peer also has this presence. A message sent before a peer's
   * turn began goes with its prompt, by design, and its `inbox_wait` then finds nothing: a test whose
   * peer must take the message through its tools waits for `listening` before it sends.
   */
  untilPresence: PeerPresenceSchema.optional(),
});
export type McpCall = z.infer<typeof McpCallSchema>;
/** What a playbook writes for one call (defaults optional). */
export type McpCallInput = z.input<typeof McpCallSchema>;

export const PlaybookEntrySchema = z.object({
  /** Front-matter data; merged into the artifact's YAML header. */
  data: z.record(z.string(), z.unknown()).optional(),
  /**
   * Markdown body. Supports {kind}, {path}, {n} (1-based occurrence), {prompt} and {extract}
   * placeholders, and {env:NAME}: the agent process's environment variable (empty when unset).
   */
  body: z.string().optional(),
  /** Full raw content (overrides data/body). */
  content: z.string().optional(),
  /** Hand in the bytes of this file as they are: a deliverable that is not text (#2535). Overrides `content`. */
  file: z.string().optional(),
  /** PNG files the write's tool call returns, each as an image in its content (#2541). */
  returns: z.array(z.string()).optional(),
  /** Do not write the file (simulates a missing deliverable). */
  skip: z.boolean().default(false),
  /** Text the agent "says" before writing; the same placeholders as `body`. */
  say: z.string().optional(),
  /**
   * A regular expression run on the prompt; `{extract}` is its first capture group (empty when
   * it does not match). Lets a test have the agent repeat one part of its task on its own.
   */
  extract: z.string().optional(),
  /** Ask the client for permission before writing (exercises the permission path). */
  askPermission: z.boolean().default(false),
  /** Stable source path to ask about independently of the attempt-specific report path. */
  permissionPath: z.string().optional(),
  /**
   * Ask the client a question before writing (#1133, #1169): an ACP `elicitation/create` with
   * this message and schema (mode `form` unless given). What came back, as JSON, is the
   * `{answer}` placeholder; a refused request is `error:<code>`.
   */
  elicit: z
    .object({
      message: z.string(),
      mode: z.string().optional(),
      url: z.string().optional(),
      requestedSchema: z.record(z.string(), z.unknown()).optional(),
    })
    .optional(),
  /** Return this stop reason instead of end_turn. */
  stopReason: z.enum(["end_turn", "max_tokens", "max_turn_requests", "refusal", "cancelled"]).optional(),
  delayMs: z.number().int().nonnegative().optional(),
  /** Never finish the turn and ignore `session/cancel` (simulates a wedged agent). */
  hang: z.boolean().default(false),
  /**
   * Change one of the session's own config options during the turn and announce it with an
   * unsolicited `config_option_update` (simulates an agent switching model by itself).
   */
  setConfig: z.object({ configId: z.string(), value: z.union([z.string(), z.boolean()]) }).optional(),
  /**
   * Tool calls over MCP over ACP made before this deliverable is written (`McpCallSchema`). A
   * cancel during them leaves the entry unconsumed, like a cancel during `delayMs`.
   *
   * With a `stateFile`, deliverables are written under that file's cross-process lock, and these
   * calls run inside it. Every agent sharing the state file waits for them, so a blocking call
   * (`inbox_wait`) or one that depends on another agent's call deadlocks or stalls until the
   * lock's timeout. Put such calls in `turnCalls`, which run outside the lock.
   */
  mcpCalls: z.array(McpCallSchema).optional(),
});
export type PlaybookEntry = z.infer<typeof PlaybookEntrySchema>;

export const PlaybookSchema = z.object({
  kinds: z.record(z.string(), z.array(PlaybookEntrySchema)).default({}),
  default: PlaybookEntrySchema.default({ skip: false, askPermission: false, hang: false }),
  /** Text emitted at the start of every turn. */
  greeting: z.string().default("Scripted agent: reading deliverables."),
  /** Sleep between updates to mimic streaming. */
  delayMs: z.number().int().nonnegative().default(0),
  /**
   * Session config options advertised in `session/new` (a model list, a mode, …). Each session
   * gets its own copy; `session/set_config_option` updates that copy's `currentValue`.
   */
  configOptions: z.array(SessionConfigOptionSchema).optional(),
  /**
   * Advertise MCP over ACP (`mcpCapabilities.acp`) at `initialize`, so Orrery may hand the session
   * its own servers (the peer tools, project memory) over the ACP connection (#704, #1398, #376).
   */
  mcpOverAcp: z.boolean().default(false),
  /**
   * Start the stdio MCP servers `session/new` declares (a `command`, its `args` and `env`), as an
   * agent without MCP over ACP does (#1855: `orrery mcp --toolset peers`): each is started while
   * `session/new` is answered, initialized and asked for its tools, and `turnCalls` and `mcpCalls`
   * reach it by name when no server of that name was declared over ACP. Each is stopped when the
   * agent exits. Off by default, so a test that declares a server it never means to run is unaffected.
   */
  stdioMcp: z.boolean().default(false),
  /**
   * Tool calls made at the start of each turn of a session, before any deliverable: the first
   * list in the first turn, the second in the second, and none after the last (an inbox turn, a
   * follow-up). Runs whether or not the prompt has a deliverables block.
   */
  turnCalls: z.array(z.array(McpCallSchema)).default([]),
  /** Synthetic values for `{var:NAME}` placeholders in MCP call arguments. */
  vars: z.record(z.string().regex(/^[A-Za-z_][A-Za-z0-9_]*$/), z.string()).default({}),
  /**
   * `metadata` (default): the prompt log keeps each call's server, tool, argument names, outcome
   * and answer size. `full`: also its arguments and its answer's text, JSON or error, for tests
   * whose values are all synthetic.
   */
  mcpTrace: z.enum(["metadata", "full"]).default("metadata"),
});
export type Playbook = z.infer<typeof PlaybookSchema>;
/** What callers write (defaults optional). */
export type PlaybookInput = z.input<typeof PlaybookSchema>;

export function parsePlaybook(raw: unknown): Playbook {
  return PlaybookSchema.parse(raw ?? {});
}
