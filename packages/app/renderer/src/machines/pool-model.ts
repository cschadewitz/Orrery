/**
 * The words the Machines surface says about remote pools (#1237), as plain functions with a
 * plain test, like `machine-model.ts`.
 *
 * Everything here comes from one `agents.list` of the focused daemon: its `pools` and its
 * `sessionSlots.inUse.remotes`. Nothing is derived that the daemon did not say. A cap it has
 * not learned yet is said to be not known, never the one session it allows meanwhile, and a
 * pool's line has no total cap, because a draining member's cap is not room for new steps.
 */
import type { RemotePoolView } from "@orrery/protocol";
import { counted, unit } from "../ui/index.js";

/** What one read said: the pools, and the slots held per remote (absent if not reported). */
export interface PoolsReport {
  pools: readonly RemotePoolView[];
  inUse: Readonly<Record<string, number>> | undefined;
  /** The daemon's clock when it answered. */
  asOf: string;
}

/** One remote, across every pool it is a member of. */
export interface PoolMemberRow {
  id: string;
  name?: string;
  /** Each pool it is in, in config order, and whether it is draining there. */
  pools: { id: string; label: string; draining: boolean }[];
  /** Sessions this daemon holds on it; undefined when the daemon did not report use. */
  used: number | undefined;
  cap: number | undefined;
  capKnown: boolean;
}

const label = (x: { id: string; name?: string | undefined }): string => x.name ?? x.id;

/** Every remote in any pool, once, in the order first met. */
export function memberRows(report: PoolsReport): PoolMemberRow[] {
  const rows = new Map<string, PoolMemberRow>();
  for (const pool of report.pools)
    for (const member of pool.members) {
      let row = rows.get(member.id);
      if (!row) {
        row = {
          id: member.id,
          ...(member.name === undefined ? {} : { name: member.name }),
          pools: [],
          used: report.inUse === undefined ? undefined : (report.inUse[member.id] ?? 0),
          cap: member.cap,
          capKnown: member.capKnown,
        };
        rows.set(member.id, row);
      }
      row.pools.push({ id: pool.id, label: label(pool), draining: member.draining });
    }
  return [...rows.values()];
}

/** "In Builders (draining), Testers". */
export function membershipText(row: PoolMemberRow): string {
  return `In ${row.pools.map((p) => (p.draining ? `${p.label} (draining)` : p.label)).join(", ")}`;
}

/** "1 of 2 agent sessions", "1 agent session · no cap", or the cap not known until it answers. */
export function memberUseText(row: PoolMemberRow): string {
  if (row.used === undefined) return "Use not reported";
  if (!row.capKnown) return `${counted(row.used, "agent session")} · cap not known until it answers`;
  if (row.cap === undefined) return `${counted(row.used, "agent session")} · no cap`;
  return unit(unit(row.used, "of"), counted(row.cap, "agent session"));
}

/**
 * "2 members · 1 draining · 1 agent session from this daemon", and "takes no new steps" when every
 * member drains. Use is held per remote, not per pool, so a remote in two pools counts in both:
 * the words say where the sessions are, not which pool's steps they serve.
 */
export function poolSummary(pool: RemotePoolView, inUse: PoolsReport["inUse"]): string {
  const draining = pool.members.filter((m) => m.draining).length;
  const parts = [counted(pool.members.length, "member")];
  if (draining > 0) parts.push(unit(draining, "draining"));
  if (inUse !== undefined) {
    const used = pool.members.reduce((sum, m) => sum + (inUse[m.id] ?? 0), 0);
    parts.push(`${counted(used, "agent session")} from this daemon`);
  }
  if (pool.members.length > 0 && draining === pool.members.length) parts.push("takes no new steps");
  return parts.join(" · ");
}

export const poolLabel = label;

/**
 * What the counts are, under them: this daemon's own sessions on each remote, as it last said.
 * Another daemon, or someone at the machine, may be using a remote this one counts at none.
 */
export const USE_NOTE =
  "Sessions are the ones this daemon holds on each remote. A remote at none may still be busy with other work.";
