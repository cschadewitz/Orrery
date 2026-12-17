/**
 * The peer message envelope, version 1 (ADR 0013, "Envelope and delivery lifecycle").
 *
 * A message is admitted once, durably, before its sender is answered; every recipient then has a
 * delivery of its own (delivery.ts). The sender is verified by the engine, never taken from the
 * agent. The body is untrusted text from another agent: it is redacted with the run's secret
 * values before it is stored, and when delivered it is framed with its verified sender under a
 * fixed notice that it grants nothing.
 *
 * The schema bounds every field at its ceiling (limits.ts); the mailbox service refuses what
 * passes the schema but exceeds the participant's configured limit, and names the limit.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";
import { PeerTimeSchema } from "./time.js";
import { PeerGroupNameSchema, PeerMessageIdSchema, PeerParticipantIdSchema, PeerScopeIdSchema } from "./ids.js";
import { PEER_LIMIT_CEILINGS } from "./limits.js";

export const PEER_ENVELOPE_VERSION = 1;

/** What a message is, for the recipient and for people reading the queue. Never authority. */
export const PeerMessageKindSchema = z.enum(["note", "question", "answer", "status"]);
export type PeerMessageKind = z.infer<typeof PeerMessageKindSchema>;

/** Ordering only: `high` moves a message ahead within its recipient's queue. Never authority. */
export const PeerPrioritySchema = z.enum(["normal", "high"]);
export type PeerPriority = z.infer<typeof PeerPrioritySchema>;

/**
 * How the sender asks for the message to be delivered (#1854):
 * - `inbox`: by tools or at the next checkpoint.
 * - `steer`: into the recipient's running turn, where its node opted in (`collaboration.steer`)
 *   and its session has a native steer; otherwise exactly as `inbox`. A request, never authority:
 *   it cannot cancel a turn, start a second prompt or skip any check.
 */
export const PeerIntentSchema = z.enum(["inbox", "steer"]);
export type PeerIntent = z.infer<typeof PeerIntentSchema>;

/** The verified sender: the participant and the generation that sent. */
export const PeerSenderSchema = z.object({
  participantId: PeerParticipantIdSchema,
  generation: z.number().int().min(1),
});
export type PeerSender = z.infer<typeof PeerSenderSchema>;

/**
 * A reference to an artifact. Checked at admission and again at every dereference: it must be
 * visible to the recipient's run under the ancestry rule, or it is dropped from what the recipient
 * sees. Holding the id grants nothing. References do not cross daemons in this release.
 */
export const PeerArtifactRefSchema = z.object({
  artifactId: z.string().min(1).max(200),
  /** The run the sender saw the artifact in, when it named one. */
  runId: z.string().min(1).max(200).optional(),
});
export type PeerArtifactRef = z.infer<typeof PeerArtifactRefSchema>;

/** What the message was admitted under: the run's pinned workflow and configuration (#332). */
export const PeerProvenanceSchema = z.object({
  workflowId: z.string().min(1),
  workflowVersion: z.string().min(1),
  /** The configuration generation the run was admitted under (#332). */
  configurationGeneration: z.string().min(1),
  /** The group the sender and every recipient share, through which the message was allowed. */
  group: PeerGroupNameSchema,
});
export type PeerProvenance = z.infer<typeof PeerProvenanceSchema>;

/** UTF-8 length, the unit every body limit counts in. */
export function peerBodyBytes(body: string): number {
  return new TextEncoder().encode(body).byteLength;
}

/** An idempotency key: the agent's, or the tool layer's derived one (participant, generation, call). */
export const PeerIdempotencyKeySchema = z.string().min(1).max(200);

export const PeerEnvelopeSchema = z
  .object({
    v: z.literal(PEER_ENVELOPE_VERSION),
    messageId: PeerMessageIdSchema,
    scopeId: PeerScopeIdSchema,
    sender: PeerSenderSchema,
    /** Participant ids, each once, at most the fan-out ceiling. Never a group or a wildcard. */
    recipients: z.array(PeerParticipantIdSchema).min(1).max(PEER_LIMIT_CEILINGS.maxFanOut),
    inReplyTo: PeerMessageIdSchema.optional(),
    threadId: PeerMessageIdSchema.optional(),
    kind: PeerMessageKindSchema,
    priority: PeerPrioritySchema,
    intent: PeerIntentSchema,
    /** ISO 8601. */
    createdAt: PeerTimeSchema,
    /** ISO 8601. After `createdAt`, by at most the TTL ceiling. */
    expiresAt: PeerTimeSchema,
    /** UTF-8, redacted with the run's secret values before it is stored. */
    body: z.string(),
    artifactRefs: z.array(PeerArtifactRefSchema).max(PEER_LIMIT_CEILINGS.maxArtifactRefs),
    idempotencyKey: PeerIdempotencyKeySchema,
    /** sha256 hex of the canonical content (`peerContentHash`, address.ts): same key, same hash. */
    contentHash: z.string().regex(/^[0-9a-f]{64}$/),
    provenance: PeerProvenanceSchema,
  })
  .superRefine((envelope, ctx) => {
    if (new Set(envelope.recipients).size !== envelope.recipients.length)
      ctx.addIssue({ code: "custom", path: ["recipients"], message: "a recipient is listed twice" });
    if (envelope.recipients.includes(envelope.sender.participantId))
      ctx.addIssue({ code: "custom", path: ["recipients"], message: "a participant cannot send to itself" });
    if (peerBodyBytes(envelope.body) > PEER_LIMIT_CEILINGS.maxBodyBytes)
      ctx.addIssue({ code: "custom", path: ["body"], message: "the body is larger than any limit allows" });
    const created = Date.parse(envelope.createdAt);
    const expires = Date.parse(envelope.expiresAt);
    if (Number.isNaN(created) || Number.isNaN(expires) || expires <= created)
      ctx.addIssue({ code: "custom", path: ["expiresAt"], message: "expiresAt must be a time after createdAt" });
    else if (expires - created > PEER_LIMIT_CEILINGS.ttlMs)
      ctx.addIssue({
        code: "custom",
        path: ["expiresAt"],
        message: "the time to live is longer than any limit allows",
      });
    if (envelope.inReplyTo === envelope.messageId)
      ctx.addIssue({ code: "custom", path: ["inReplyTo"], message: "a message cannot reply to itself" });
  });
export type PeerEnvelope = z.infer<typeof PeerEnvelopeSchema>;
