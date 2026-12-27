/**
 * Adding a machine to the configuration without YAML (#1233 step 6, #1229, #1237): the field
 * edits that put one `remotes[]` entry, and optionally its membership of one `pools[]` entry,
 * into a workspace's config document. Node-free, so the desktop app's renderer (through
 * `@orrery/protocol`), the CLI and the daemon all plan the same edits.
 *
 * It reads the document as YAML parsed it (before schema defaults), the way a form does, and
 * answers with edits that `config.set { edits }` lowers against that exact revision, keeping
 * every comment and byte outside the touched entries. It never rewrites an entry somebody
 * wrote: an entry with the same id that says something else is a conflict, with the reason.
 */
import { DAEMON_AGENT_TYPE, type RemoteDaemonSpec } from "./agent.js";

/** The shape of `config.set`'s structured edits (`ConfigEditIntent` in `@orrery/protocol`). */
export type RemoteConfigEdit =
  | { kind: "set"; path: (string | number)[]; value: unknown }
  | { kind: "insert"; path: (string | number)[]; index: number; value: unknown }
  | { kind: "remove"; path: (string | number)[] };

export type RemoteConfigPlan =
  /** Apply these, in order. */
  | { kind: "edits"; edits: RemoteConfigEdit[] }
  /** The document already says all of it. */
  | { kind: "current" }
  /** Something the person wrote is in the way; nothing should be written. */
  | { kind: "conflict"; reason: string };

const ID = /^[a-z0-9][a-z0-9-]{0,62}$/;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

/** The connection fields that make two entries the same machine: everything but the name. */
const SAME_MACHINE = [
  "destination",
  "sshPort",
  "identityFile",
  "remotePort",
  "serverCommand",
  "serverConfig",
  // Which credential delegation sends there: another file is another credential, with its own
  // scope, so an entry naming one is never taken for the machine being added (#1634 review).
  "credentialFile",
] as const;

/** The tailnet node an entry is bound to (#1229), or undefined. */
const nodeOf = (entry: Record<string, unknown>): unknown => (isRecord(entry.tailnet) ? entry.tailnet.node : undefined);

function sameMachine(written: Record<string, unknown>, wanted: RemoteDaemonSpec): boolean {
  // A missing remotePort is the default port, 6722, on either side.
  const port = (value: unknown) => (value === undefined ? 6722 : value);
  return (
    SAME_MACHINE.every((key) =>
      key === "remotePort" ? port(written[key]) === port(wanted[key]) : written[key] === wanted[key],
    ) &&
    // Bound to the same tailnet node, or both unbound: another node is another machine.
    nodeOf(written) === wanted.tailnet?.node &&
    written.jump === undefined &&
    wanted.jump === undefined
  );
}

/**
 * The edits that make `document` (the config as parsed, or `undefined` for an empty file) hold
 * `remote` and, with `poolId`, list it as a member of that pool, creating the pool when there is
 * none. Idempotent: run again on its own result it answers `current`.
 */
export function withRemote(document: unknown, remote: RemoteDaemonSpec, poolId?: string): RemoteConfigPlan {
  if (!ID.test(remote.id)) return { kind: "conflict", reason: `${remote.id} is not a usable remote id.` };
  if (poolId !== undefined && !ID.test(poolId))
    return { kind: "conflict", reason: `${poolId} is not a usable pool id.` };
  if (document !== undefined && document !== null && !isRecord(document))
    return { kind: "conflict", reason: "The configuration is not a map." };
  const config = isRecord(document) ? document : {};
  const edits: RemoteConfigEdit[] = [];
  const entry: Record<string, unknown> = { ...remote };

  const remotes = config.remotes;
  if (remotes === undefined || remotes === null) edits.push({ kind: "set", path: ["remotes"], value: [entry] });
  else if (!Array.isArray(remotes)) return { kind: "conflict", reason: "remotes is not a list." };
  else {
    const same = remotes.filter((item) => isRecord(item) && item.id === remote.id);
    if (same.length > 1) return { kind: "conflict", reason: `More than one remote has the id ${remote.id}.` };
    const existing = same[0];
    if (existing && isRecord(existing)) {
      // The same entry written before it was bound to a tailnet node (#1229): bind it.
      if (
        remote.tailnet !== undefined &&
        existing.tailnet === undefined &&
        sameMachine(existing, { ...remote, tailnet: undefined })
      )
        edits.push({
          kind: "set",
          path: ["remotes", remotes.indexOf(existing), "tailnet"],
          value: { ...remote.tailnet },
        });
      else if (!sameMachine(existing, remote))
        return {
          kind: "conflict",
          reason: `A remote with the id ${remote.id} already points somewhere else. Pick another id, or change that remote.`,
        };
    } else {
      const other = remotes.find(
        (item) =>
          isRecord(item) &&
          item.jump === undefined &&
          (item.destination === remote.destination ||
            (remote.tailnet !== undefined && nodeOf(item) === remote.tailnet.node)),
      );
      if (isRecord(other) && typeof other.id === "string")
        return {
          kind: "conflict",
          reason: `${remote.destination} is already the remote ${other.id}. Use that id, or remove it first.`,
        };
      edits.push({ kind: "insert", path: ["remotes"], index: remotes.length, value: entry });
    }
  }

  if (poolId !== undefined) {
    const pools = config.pools;
    if (pools === undefined || pools === null)
      edits.push({ kind: "set", path: ["pools"], value: [{ id: poolId, remotes: [remote.id] }] });
    else if (!Array.isArray(pools)) return { kind: "conflict", reason: "pools is not a list." };
    else {
      const at = pools.findIndex((item) => isRecord(item) && item.id === poolId);
      if (at < 0)
        edits.push({
          kind: "insert",
          path: ["pools"],
          index: pools.length,
          value: { id: poolId, remotes: [remote.id] },
        });
      else {
        const members = (pools[at] as Record<string, unknown>).remotes;
        if (!Array.isArray(members)) return { kind: "conflict", reason: `The pool ${poolId} has no list of remotes.` };
        if (!members.includes(remote.id))
          edits.push({ kind: "insert", path: ["pools", at, "remotes"], index: members.length, value: remote.id });
      }
    }
  }
  return edits.length ? { kind: "edits", edits } : { kind: "current" };
}

/** Whether an agent in the document delegates to the pool. */
export function hasPoolAgent(document: unknown, poolId: string): boolean {
  const agents = isRecord(document) ? document.agents : undefined;
  return (
    Array.isArray(agents) &&
    agents.some((item) => isRecord(item) && item.type === DAEMON_AGENT_TYPE && item.pool === poolId)
  );
}

/**
 * The edits that add the agent whose steps the members of `pool` run, each as a run of `workflow`
 * there. Without one, nothing delegates to the pool and its members cannot be enrolled. A pool
 * that has an agent answers `current`; an id another agent has is a conflict.
 */
export function withPoolAgent(
  document: unknown,
  agent: { id: string; pool: string; workflow: string },
): RemoteConfigPlan {
  if (!ID.test(agent.id)) return { kind: "conflict", reason: `${agent.id} is not a usable agent id.` };
  if (hasPoolAgent(document, agent.pool)) return { kind: "current" };
  // `per-step`: a pool picks a member for each step, so no session outlives one.
  const value = {
    id: agent.id,
    type: DAEMON_AGENT_TYPE,
    pool: agent.pool,
    workflow: agent.workflow,
    sessionMode: "per-step",
  };
  const agents = isRecord(document) ? document.agents : undefined;
  if (agents === undefined || agents === null)
    return { kind: "edits", edits: [{ kind: "set", path: ["agents"], value: [value] }] };
  if (!Array.isArray(agents)) return { kind: "conflict", reason: "agents is not a list." };
  if (agents.some((item) => isRecord(item) && item.id === agent.id))
    return { kind: "conflict", reason: `Another agent has the id ${agent.id}. Pick another id.` };
  return { kind: "edits", edits: [{ kind: "insert", path: ["agents"], index: agents.length, value }] };
}

/** The pool `poolId` in the document, with its index, or why it cannot be edited. */
function poolAt(
  document: unknown,
  poolId: string,
  remoteId: string,
): { at: number; members: unknown[]; draining: unknown[] | undefined } | { conflict: string } {
  const pools = isRecord(document) ? document.pools : undefined;
  if (!Array.isArray(pools)) return { conflict: `There is no pool ${poolId}.` };
  const matches = pools.filter((item) => isRecord(item) && item.id === poolId);
  if (matches.length !== 1)
    return { conflict: matches.length ? `More than one pool has the id ${poolId}.` : `There is no pool ${poolId}.` };
  const pool = matches[0] as Record<string, unknown>;
  const members = pool.remotes;
  if (!Array.isArray(members)) return { conflict: `The pool ${poolId} has no list of remotes.` };
  if (members.filter((m) => m === remoteId).length !== 1)
    return { conflict: `${remoteId} is not listed once in the pool ${poolId}.` };
  const draining = pool.draining;
  if (draining !== undefined && draining !== null && !Array.isArray(draining))
    return { conflict: `The pool ${poolId}'s draining is not a list.` };
  return { at: pools.indexOf(pool), members, draining: Array.isArray(draining) ? draining : undefined };
}

/**
 * The edits that start (`draining: true`) or stop draining member `remoteId` of pool `poolId`
 * (#1237): its id added to or taken out of `pools[].draining`. A draining member is given no
 * new step; a step already bound to it still finishes there. The key goes when its list empties.
 */
export function withDraining(document: unknown, poolId: string, remoteId: string, draining: boolean): RemoteConfigPlan {
  const pool = poolAt(document, poolId, remoteId);
  if ("conflict" in pool) return { kind: "conflict", reason: pool.conflict };
  const list = pool.draining ?? [];
  const listed = list.includes(remoteId);
  if (listed === draining) return { kind: "current" };
  if (draining)
    return {
      kind: "edits",
      edits: [
        pool.draining === undefined
          ? { kind: "set", path: ["pools", pool.at, "draining"], value: [remoteId] }
          : { kind: "insert", path: ["pools", pool.at, "draining"], index: list.length, value: remoteId },
      ],
    };
  return { kind: "edits", edits: [undrain(pool.at, list, remoteId)] };
}

/** Take `remoteId` out of a pool's `draining` list: the item, or the key with its last item. */
function undrain(at: number, list: readonly unknown[], remoteId: string): RemoteConfigEdit {
  return list.every((m) => m === remoteId)
    ? { kind: "remove", path: ["pools", at, "draining"] }
    : { kind: "remove", path: ["pools", at, "draining", list.indexOf(remoteId)] };
}

/**
 * The edits that take member `remoteId` out of pool `poolId` once it is draining (#1237): its id
 * leaves `remotes` and `draining`. Its `remotes[]` entry stays, so a step bound to it can still
 * be recovered there. Refused while it is not draining (drain it first, so no new step goes
 * there while sessions finish), and for the last member (a pool keeps at least one).
 */
export function withoutPoolMember(document: unknown, poolId: string, remoteId: string): RemoteConfigPlan {
  const pool = poolAt(document, poolId, remoteId);
  if ("conflict" in pool) return { kind: "conflict", reason: pool.conflict };
  if (!(pool.draining ?? []).includes(remoteId))
    return {
      kind: "conflict",
      reason: `Drain ${remoteId} first, so the pool sends it no new step while the ones on it finish.`,
    };
  if (pool.members.length === 1)
    return {
      kind: "conflict",
      reason: `${remoteId} is the only member of the pool ${poolId}. Add another member first, or remove the pool in Raw.`,
    };
  // Item by item, so every other line of the entry (and its comments) stays as written.
  return {
    kind: "edits",
    edits: [
      { kind: "remove", path: ["pools", pool.at, "remotes", pool.members.indexOf(remoteId)] },
      undrain(pool.at, pool.draining!, remoteId),
    ],
  };
}

/**
 * The remote id to suggest for a machine: its MagicDNS host label (or host name), in the id
 * alphabet, made unique against the ids already taken.
 */
export function remoteIdFor(name: string, taken: ReadonlySet<string>): string {
  const label = name.slice(name.lastIndexOf("@") + 1).split(".")[0] ?? "";
  // Dashes trimmed by hand: a `/^-+|-+$/` regex is polynomial on a long run of them.
  const dashed = label
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .slice(0, 56);
  let from = 0;
  let to = dashed.length;
  while (from < to && dashed[from] === "-") from += 1;
  while (to > from && dashed[to - 1] === "-") to -= 1;
  const base = dashed.slice(from, to) || "remote";
  const start = /^[a-z0-9]/.test(base) ? base : `r-${base}`;
  let id = start;
  for (let n = 2; taken.has(id); n++) id = `${start}-${n}`;
  return id;
}

/**
 * The workflows a config's agents delegate to one remote, sorted and once each: those of
 * agents that name it as their `profile:`, and those of agents whose `pool:` lists it (#1237).
 * What an enrollment issues that remote's credential for.
 */
export function workflowsDelegatedTo(
  config: {
    agents: readonly {
      type: string;
      profile?: string | undefined;
      pool?: string | undefined;
      workflow?: string | undefined;
    }[];
    pools?: readonly { id: string; remotes: readonly string[] }[];
  },
  id: string,
): string[] {
  const pools = new Set((config.pools ?? []).filter((pool) => pool.remotes.includes(id)).map((pool) => pool.id));
  return [
    ...new Set(
      config.agents.flatMap((a) =>
        a.type === "orrery-daemon" &&
        a.workflow !== undefined &&
        (a.profile === id || (a.pool !== undefined && pools.has(a.pool)))
          ? [a.workflow]
          : [],
      ),
    ),
  ].sort();
}
