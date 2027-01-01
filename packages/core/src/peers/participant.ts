/**
 * A peer participant (ADR 0013): one step visit that joins a collaboration group, with an address
 * that survives a retry or a replaced session and a generation that tells the current attempt
 * from a stale one.
 *
 * Authority never comes from anything here. A participant's identity is its binding, which the
 * engine verifies for every call; `attempt`, `label` and `role` are attributes for people to read.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";
import { PeerTimeSchema } from "./time.js";
import { PeerGroupNameSchema, PeerParticipantIdSchema, PeerScopeIdSchema } from "./ids.js";
import { PeerActionSchema } from "./scope.js";
import { PEER_LIMIT_CEILINGS } from "./limits.js";

/**
 * What a participant is bound to.
 * - `step`: one visit of a workflow agent step. `delegationId` is `TurnContext.delegationId`, the
 *   first attempt's step run id, the same for every retry of the visit; the participant id is
 *   derived from it (`peerParticipantId`, address.ts). `runId` is the run the step belongs to,
 *   which may be a child of the scope's root run.
 * - `principal` (#1890, protocol 2.104): a principal-bound participant, whose authority is its
 *   verified credential (`peers.participate`, read again at every operation), not a run. This
 *   release registers one only for a daemon's coordinator thread: `threadId` is the thread, and
 *   `principalId` its owner, the only principal that thread may participate as. A person sending
 *   from the app with no thread stays reserved. It always receives by `pull`; nothing else does.
 */
export const PeerBindingSchema = z.discriminatedUnion("kind", [
  z.object({
    kind: z.literal("step"),
    runId: z.string().min(1),
    delegationId: z.string().min(1),
    nodeId: z.string().min(1),
    /** Which parallel branch or dispatched item, where the node runs in more than one. */
    branchKey: z.string().min(1).optional(),
  }),
  z.object({
    kind: z.literal("principal"),
    principalId: z.string().min(1),
    /** The coordinator thread it is bound to (#1890). Absent: reserved (a person with no thread). */
    threadId: z.string().min(1).max(200).optional(),
  }),
]);
export type PeerBinding = z.infer<typeof PeerBindingSchema>;
export type PeerBindingKind = PeerBinding["kind"];
/** The binding kinds this release implements. Any other is reserved and refused. */
export const PEER_SUPPORTED_BINDING_KINDS: readonly PeerBindingKind[] = ["step", "principal"];

/**
 * How a participant receives, as its open session actually supports it (never from the agent's
 * name or configuration):
 * - `tools`: it reads its inbox through the peer tools, and also gets checkpoint delivery.
 * - `checkpoint`: only at prompt boundaries (the block before a prompt, inbox turns). It cannot send.
 * - `none`: it does not receive (its node does not grant `receive`).
 * - `pull`: a principal participant's (#1890), which reads through the daemon API
 *   (`peers.inbox`) and `peers.changed`. Only a principal participant has it, and it always has it.
 */
export const PeerDeliveryModeSchema = z.enum(["tools", "checkpoint", "none", "pull"]);
export type PeerDeliveryMode = z.infer<typeof PeerDeliveryModeSchema>;
export const PEER_SUPPORTED_DELIVERY_MODES: readonly PeerDeliveryMode[] = ["tools", "checkpoint", "none", "pull"];

/**
 * Presence, computed when read from the live process and never stored or guessed from history
 * (`livePeerPresence` in the engine, #2254):
 * - `listening`: its turn is inside a blocking `inbox_wait`.
 * - `busy`: a turn is running.
 * - `idle`: the session is held and no turn runs (between follow-ups).
 * - `disconnected`: registered, but no live process holds the run's lease, or this daemon holds
 *   it and no session answers for the participant here yet (before its session opens, between
 *   attempts).
 * - `terminal`: the participant is closed.
 * - `unknown`: this daemon cannot tell: another process drives the run, or the participant is not
 *   one of this daemon's steps (a bridged participant, whose remote daemon drives it, or a
 *   principal participant, which reads by pull).
 */
export const PeerPresenceSchema = z.enum(["listening", "busy", "idle", "disconnected", "terminal", "unknown"]);
export type PeerPresence = z.infer<typeof PeerPresenceSchema>;

/** Why a participant closed. A closed participant never reopens; a replayed registration cannot. */
export const PeerCloseReasonSchema = z.enum([
  /** The step completed. */
  "step-completed",
  /** The step failed for good (no retry follows). */
  "step-failed",
  /** The step or its run was cancelled. */
  "cancelled",
  /** The run ended while the participant was still registered. */
  "run-ended",
  /** The run owner's `peers.use` (a principal participant's own `peers.participate`) was revoked. */
  "revoked",
]);
export type PeerCloseReason = z.infer<typeof PeerCloseReasonSchema>;

/** The current attempt. Attributes only, never authority; replaced as a whole on a new generation. */
export const PeerAttemptSchema = z.object({
  /**
   * The current attempt's step run. A principal participant has no step: for it this is the
   * coordinator thread it is bound to (`binding.threadId`), an attribute like the rest.
   */
  stepRunId: z.string().min(1),
  sessionId: z.string().min(1).optional(),
  agentId: z.string().min(1).optional(),
  hostId: z.string().min(1).optional(),
  /** The daemon workspace the attempt runs in. A bridged participant's is the remote daemon's. */
  workspaceId: z.string().min(1).optional(),
});
export type PeerAttempt = z.infer<typeof PeerAttemptSchema>;

/**
 * A participant mirrored into its home scope from a delegated remote run (the delegation bridge,
 * #376). Its authority is checked at both ends; this records only where it came from.
 */
export const PeerBridgedOriginSchema = z.object({
  /** The remote daemon's workspace identity. */
  workspaceId: z.string().min(1),
  /** The participant's id in the remote daemon's own scope. */
  remoteParticipantId: PeerParticipantIdSchema,
});
export type PeerBridgedOrigin = z.infer<typeof PeerBridgedOriginSchema>;

export const PeerParticipantStateSchema = z.enum(["registered", "closed"]);
export type PeerParticipantState = z.infer<typeof PeerParticipantStateSchema>;

/** A participant as the mailbox journal holds it. Presence is not here: it is computed on read. */
export const PeerParticipantSchema = z.object({
  participantId: PeerParticipantIdSchema,
  scopeId: PeerScopeIdSchema,
  /** At least one; a participant is found only by members of a group it is in. */
  groups: z.array(PeerGroupNameSchema).min(1).max(8),
  binding: PeerBindingSchema,
  /** The workflow's role name. An attribute. */
  role: z.string().min(1).max(64).optional(),
  /** A display label, such as the node's title. An attribute. */
  label: z.string().min(1).max(120),
  /**
   * The root run's recorded starter (#365): whose `peers.use` grant this participant runs under.
   * A principal participant's is its own principal (`binding.principalId`), whose
   * `peers.participate` it runs under.
   */
  ownerPrincipalId: z.string().min(1),
  /** Starts at 1; advances on every new attempt and every replaced session. */
  generation: z.number().int().min(1),
  attempt: PeerAttemptSchema,
  /** What its node grants (`collaboration.can`). */
  can: z.array(PeerActionSchema).min(1),
  deliveryMode: PeerDeliveryModeSchema,
  /** Its node opted in to in-turn steering (`collaboration.steer: true`, #1854). Default off. */
  steer: z.boolean(),
  /** Extra inbox turns its step may take per visit (`collaboration.inboxTurns`, default 1, 0 off). */
  inboxTurns: z.number().int().min(0).max(PEER_LIMIT_CEILINGS.inboxTurns),
  bridged: PeerBridgedOriginSchema.optional(),
  state: PeerParticipantStateSchema,
  closeReason: PeerCloseReasonSchema.optional(),
  /** ISO 8601, as every time in the journal. */
  registeredAt: PeerTimeSchema,
  closedAt: PeerTimeSchema.optional(),
});
export type PeerParticipant = z.infer<typeof PeerParticipantSchema>;
