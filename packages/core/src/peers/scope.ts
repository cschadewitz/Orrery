/**
 * Where peers may find each other (ADR 0013): the collaboration scope and what a participant may
 * do in it.
 *
 * A scope has one home, the daemon that owns its root run, and one journal keyed by its opaque id.
 * The MVP implements the `run` kind only: one root run and every run under it, which matches the
 * rule that a run's access is its root run's. `workspace` is reserved for a later participant that
 * works across runs (a daemon-level coordinator); it parses, so a journal written by a later
 * release is read rather than rejected as malformed, and the reducer refuses it with
 * `PEER_UNSUPPORTED` (`assertPeerEventSupported`, reducer.ts).
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";
import { PeerScopeIdSchema } from "./ids.js";

export const PeerScopeKindSchema = z.enum(["run", "workspace"]);
export type PeerScopeKind = z.infer<typeof PeerScopeKindSchema>;
/** The scope kinds this release implements. Any other is reserved and refused. */
export const PEER_SUPPORTED_SCOPE_KINDS: readonly PeerScopeKind[] = ["run"];

export const PeerScopeSchema = z.discriminatedUnion("kind", [
  z.object({
    kind: z.literal("run"),
    scopeId: PeerScopeIdSchema,
    /** The root run. Every run under it shares the scope. */
    rootRunId: z.string().min(1),
  }),
  /** Reserved (ADR 0013, "Compatibility with a daemon-level coordinator"). Refused by the reducer. */
  z.object({
    kind: z.literal("workspace"),
    scopeId: PeerScopeIdSchema,
    workspaceId: z.string().min(1),
  }),
]);
export type PeerScope = z.infer<typeof PeerScopeSchema>;

/**
 * What a workflow node lets its participant do (`collaboration.can`):
 * - `discover`: list the members of its groups (`peers_list`).
 * - `send`: send and reply (`peer_send`). Needs a tool route; refused at validation on a route
 *   with none.
 * - `receive`: be a recipient (`inbox_*` tools and checkpoint delivery).
 */
export const PeerActionSchema = z.enum(["discover", "send", "receive"]);
export type PeerAction = z.infer<typeof PeerActionSchema>;

/** The experimental flag every peer method, tool, notification, config key and permission is behind (#1853). */
export const PEER_COLLABORATION_FLAG = "peer-collaboration";
