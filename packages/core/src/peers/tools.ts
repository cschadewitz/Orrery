/**
 * The five peer tools' names and arguments (ADR 0013, "Peer tools"), the one definition every
 * route shares: the ACP relay's `orrery-peers` server, the Claude Agent SDK's in-process `orrery`
 * server, Codex app-server's `orrery` dynamic tools, and the `orrery peers-mcp` shim.
 *
 * Arguments come from an agent, so they are untrusted and bounded here. None names a sender: the
 * engine binds every call to the calling session's participant and generation. The handlers and
 * the fixed refusal texts are `@orrery/agents` (peer-tools.ts).
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";
import { PeerIdempotencyKeySchema, PeerMessageKindSchema, PeerPrioritySchema } from "./envelope.js";
import { PeerMessageIdSchema, PeerParticipantIdSchema } from "./ids.js";
import { PEER_LIMIT_CEILINGS } from "./limits.js";

export const PEER_TOOL_NAMES = ["peers_list", "peer_send", "inbox_read", "inbox_wait", "inbox_ack"] as const;
export const PeerToolNameSchema = z.enum(PEER_TOOL_NAMES);
export type PeerToolName = (typeof PEER_TOOL_NAMES)[number];

export function isPeerToolName(name: string): name is PeerToolName {
  return (PEER_TOOL_NAMES as readonly string[]).includes(name);
}

const MAX_PAGE = 100;

/** `peers_list`: the members of the caller's groups, one page. */
export const PeersListArgsSchema = z
  .object({
    cursor: z.string().min(1).max(200).optional(),
    limit: z.number().int().min(1).max(MAX_PAGE).optional(),
  })
  .strict();

/** `peer_send`: one message to named participants. A reply names `in_reply_to`. */
export const PeerSendArgsSchema = z
  .object({
    to: z.array(PeerParticipantIdSchema).min(1).max(PEER_LIMIT_CEILINGS.maxFanOut),
    /** Characters, bounded at the byte ceiling (a character is at least one byte); the service checks bytes. */
    body: z.string().min(1).max(PEER_LIMIT_CEILINGS.maxBodyBytes),
    kind: PeerMessageKindSchema.optional(),
    in_reply_to: PeerMessageIdSchema.optional(),
    thread_id: PeerMessageIdSchema.optional(),
    priority: PeerPrioritySchema.optional(),
    /** Ask for delivery into the recipient's running turn where it opted in (#1854). */
    steer: z.boolean().optional(),
    artifact_refs: z.array(z.string().min(1).max(200)).max(PEER_LIMIT_CEILINGS.maxArtifactRefs).optional(),
    /** Absent: derived from participant, generation, turn and tool-call id, so a repeated call cannot double-send. */
    idempotency_key: PeerIdempotencyKeySchema.optional(),
  })
  .strict();

/** `inbox_read`: claim and hand over waiting messages, oldest first. */
export const InboxReadArgsSchema = z
  .object({
    max: z.number().int().min(1).max(PEER_LIMIT_CEILINGS.maxBatchMessages).optional(),
  })
  .strict();

/** `inbox_wait`: block until a message waits or the time passes. A timeout is an answer, not an error. */
export const InboxWaitArgsSchema = z
  .object({
    timeout_ms: z.number().int().min(1).max(PEER_LIMIT_CEILINGS.inboxWaitMaxMs).optional(),
  })
  .strict();

/** `inbox_ack`: acknowledge received messages. Receipt of an acknowledgment, not agreement. */
export const InboxAckArgsSchema = z
  .object({
    message_ids: z.array(PeerMessageIdSchema).min(1).max(PEER_LIMIT_CEILINGS.maxBatchMessages),
    /**
     * The `receipt` of the `inbox_read` answer that handed these messages over: proof that this
     * answer, not an earlier one, reached the agent. With it the whole batch counts as received.
     */
    receipt: z.string().min(1).max(200).optional(),
  })
  .strict();

export type PeersListArgs = z.infer<typeof PeersListArgsSchema>;
export type PeerSendArgs = z.infer<typeof PeerSendArgsSchema>;
export type InboxReadArgs = z.infer<typeof InboxReadArgsSchema>;
export type InboxWaitArgs = z.infer<typeof InboxWaitArgsSchema>;
export type InboxAckArgs = z.infer<typeof InboxAckArgsSchema>;

export const PEER_TOOL_ARGS = {
  peers_list: PeersListArgsSchema,
  peer_send: PeerSendArgsSchema,
  inbox_read: InboxReadArgsSchema,
  inbox_wait: InboxWaitArgsSchema,
  inbox_ack: InboxAckArgsSchema,
} as const satisfies Record<PeerToolName, z.ZodType>;

export interface PeerToolArgs {
  peers_list: PeersListArgs;
  peer_send: PeerSendArgs;
  inbox_read: InboxReadArgs;
  inbox_wait: InboxWaitArgs;
  inbox_ack: InboxAckArgs;
}

/** A tool's arguments as JSON Schema, for an MCP `tools/list` or a Codex dynamic tool spec. */
export function peerToolInputSchema(name: PeerToolName): Record<string, unknown> {
  const { $schema: _ignored, ...schema } = z.toJSONSchema(PEER_TOOL_ARGS[name], { io: "input" }) as Record<
    string,
    unknown
  >;
  return schema;
}
