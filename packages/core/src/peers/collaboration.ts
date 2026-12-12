/**
 * The `collaboration` settings (#373, ADR 0013): the workspace ceiling in `orrery.config.yaml` and
 * each agent node's selection in a workflow, and the one resolver that checks a node's selection
 * against the ceiling. The resolver is pure and runs at load, at launch preview and at session
 * open, so the three cannot disagree; the engine digests what it resolves into the launch
 * provenance (`packages/engine/src/peers/collaboration.ts`).
 *
 * ```yaml
 * # orrery.config.yaml: the workspace ceiling
 * collaboration:
 *   groups: { build-team: { maxParticipants: 8 } }
 *   limits: { ttlMs: 3600000, maxBodyBytes: 16384, mailboxDepth: 64 }
 * # a workflow's agent node
 * collaboration: { group: build-team, can: [discover, send, receive], inboxTurns: 1 }
 * ```
 *
 * A workflow may only use groups the configuration names; sharing a workspace, a parent or an
 * agent grants nothing. Everything here is read only with the `peer-collaboration` flag on.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";
import { PeerGroupNameSchema, type PeerGroupName } from "./ids.js";
import { PEER_LIMIT_CEILINGS, PeerLimitsSchema, resolvePeerLimits, type PeerLimits } from "./limits.js";
import { PeerActionSchema, type PeerAction } from "./scope.js";

/** The most participants one group may hold in one scope, whatever the configuration says. */
export const PEER_GROUP_PARTICIPANTS_CEILING = 64;
/** A group's participant bound when its configuration states none. */
export const PEER_GROUP_PARTICIPANTS_DEFAULT = 8;
/** How many groups one node may join (the participant record's bound). */
export const PEER_NODE_GROUPS_MAX = 8;

export const PeerGroupConfigSchema = z
  .object({
    /** Open participants one scope may hold in this group at once. */
    maxParticipants: z
      .number()
      .int()
      .min(1)
      .max(PEER_GROUP_PARTICIPANTS_CEILING)
      .default(PEER_GROUP_PARTICIPANTS_DEFAULT),
  })
  .strict();
export type PeerGroupConfig = z.infer<typeof PeerGroupConfigSchema>;

/** `collaboration` in `orrery.config.yaml`: the groups a workflow may use, and the workspace's limits. */
export const PeerCollaborationConfigSchema = z
  .object({
    groups: z.record(PeerGroupNameSchema, PeerGroupConfigSchema).default({}),
    limits: PeerLimitsSchema.optional(),
  })
  .strict();
export type PeerCollaborationConfig = z.infer<typeof PeerCollaborationConfigSchema>;

/**
 * `collaboration` on an agent node: which groups its participant joins, what it may do there,
 * how many extra inbox turns its step may take, whether it accepts steering (#1854), and any
 * limit it lowers below the workspace's.
 */
export const NodeCollaborationSchema = z
  .object({
    /** One group or several. Each must be one the configuration names. */
    group: z.union([PeerGroupNameSchema, z.array(PeerGroupNameSchema).min(1).max(PEER_NODE_GROUPS_MAX)]),
    can: z.array(PeerActionSchema).min(1),
    /** Extra inbox turns per step visit; default 1, 0 turns them off. Bounded by the workspace's limit. */
    inboxTurns: z.number().int().min(0).max(PEER_LIMIT_CEILINGS.inboxTurns).optional(),
    /** Accept `steer` messages into a running turn (#1854). Default off. */
    steer: z.boolean().optional(),
    /** Lower any limit for this node's participant; never raised past the workspace's. */
    limits: PeerLimitsSchema.optional(),
  })
  .strict();
export type NodeCollaboration = z.infer<typeof NodeCollaborationSchema>;

/** A node's collaboration as the resolver settled it: what the participant registers with. */
export interface ResolvedNodeCollaboration {
  readonly groups: readonly PeerGroupName[];
  readonly can: readonly PeerAction[];
  readonly inboxTurns: number;
  readonly steer: boolean;
  /** The effective limits: defaults, then the workspace's, then the node's (which only lower). */
  readonly limits: PeerLimits;
  /** Each group's participant bound, from the configuration. */
  readonly maxParticipants: Readonly<Record<string, number>>;
}

export interface CollaborationIssue {
  /** Where, relative to the node's `collaboration` (`.group`, `.can.1`) or the config's (`collaboration.limits`). */
  readonly path: string;
  readonly message: string;
}

export type CollaborationResolution =
  | { readonly ok: true; readonly value: ResolvedNodeCollaboration }
  | { readonly ok: false; readonly errors: readonly CollaborationIssue[] };

/** A node's group selection as a list, in the order written. */
export function nodeCollaborationGroups(node: NodeCollaboration): PeerGroupName[] {
  return typeof node.group === "string" ? [node.group] : [...node.group];
}

/**
 * Check one node's selection against the workspace's configuration and settle it. Every problem is
 * reported, each naming the field it is about; nothing is guessed. `config` absent means the
 * workspace configures no collaboration, so no group exists.
 */
export function resolveNodeCollaboration(
  config: PeerCollaborationConfig | undefined,
  node: NodeCollaboration,
): CollaborationResolution {
  const errors: CollaborationIssue[] = [];
  const groups = nodeCollaborationGroups(node);
  const known = config?.groups ?? {};
  groups.forEach((group, i) => {
    const path = typeof node.group === "string" ? ".group" : `.group.${i}`;
    if (!Object.hasOwn(known, group))
      errors.push({
        path,
        message: config
          ? `group '${group}' is not one the configuration names under collaboration.groups`
          : `group '${group}' needs a collaboration.groups entry in the configuration`,
      });
    if (groups.indexOf(group) !== i) errors.push({ path, message: `group '${group}' is listed twice` });
  });
  node.can.forEach((action, i) => {
    if (node.can.indexOf(action) !== i) errors.push({ path: `.can.${i}`, message: `'${action}' is listed twice` });
  });
  let limits: PeerLimits | undefined;
  try {
    limits = resolvePeerLimits(config?.limits, node.limits);
  } catch (error) {
    errors.push({ path: ".limits", message: error instanceof Error ? error.message : String(error) });
  }
  const inboxTurns = Math.min(node.inboxTurns ?? 1, limits?.inboxTurns ?? 0);
  // The effective limits combine the workspace's `collaboration.limits` with this node's own
  // `.limits` (which only lower them), so a message names both places rather than guess which.
  const source = node.limits ? "the effective limit (the workspace's and this node's .limits)" : "the workspace's";
  if (node.inboxTurns !== undefined && limits && node.inboxTurns > limits.inboxTurns)
    errors.push({
      path: ".inboxTurns",
      message: `inboxTurns ${node.inboxTurns} is above ${source} collaboration.limits.inboxTurns (${limits.inboxTurns})`,
    });
  if (node.inboxTurns !== undefined && node.inboxTurns > 0 && !node.can.includes("receive"))
    errors.push({
      path: ".inboxTurns",
      message: "inbox turns read messages, so a node that takes them must also be able to receive ('receive' in can)",
    });
  if (node.steer === true && !node.can.includes("receive"))
    errors.push({
      path: ".steer",
      message: "a node that accepts steering must also be able to receive ('receive' in can)",
    });
  if (node.steer === true && limits?.steersPerStep === 0)
    errors.push({
      path: ".steer",
      message: `steering is turned off by ${source} collaboration.limits.steersPerStep: 0`,
    });
  if (errors.length > 0 || !limits) return { ok: false, errors };
  return {
    ok: true,
    value: {
      groups,
      can: [...node.can],
      inboxTurns: node.can.includes("receive") ? inboxTurns : 0,
      steer: node.steer === true,
      limits,
      maxParticipants: Object.fromEntries(groups.map((group) => [group, known[group]!.maxParticipants])),
    },
  };
}
