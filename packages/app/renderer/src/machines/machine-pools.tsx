/**
 * The focused machine's remote pools on the Machines surface (#1237, flag `tailnet-hosts`):
 * a line per pool (its members, how many drain, the sessions on them), then a line per remote
 * (the pools it is in, where it drains, its sessions against its cap). What the daemon said
 * and when, from `use-pools.ts`; the words are `pool-model.ts`'s. The counts are this daemon's
 * own sessions as it last said, and the panel says so: never that a remote is idle.
 */
import type { JSX } from "react";
import { Button, Text, Time, textClass } from "../ui/index.js";
import { USE_NOTE, memberRows, memberUseText, membershipText, poolLabel, poolSummary } from "./pool-model.js";
import type { PoolsRead } from "./use-pools.js";

/** A name a person gave reads as prose; a bare config id is machine text (rule 8). */
const nameClass = (x: { name?: string | undefined }): string =>
  x.name === undefined ? textClass("mono-strong") : textClass("body");

/** Nothing at all when the daemon has no pools configured: most machines have none. */
export function MachinePools({ pools }: { pools: PoolsRead }): JSX.Element | null {
  const { report, reading, check } = pools;
  if (report.pools.length === 0) return null;
  const rows = memberRows(report);
  return (
    <div className="orrery-machine__group">
      <Text style="eyebrow" as="h3" className="orrery-machine__group-head">
        Pools
      </Text>
      <ul className="orrery-machine__list" aria-label="Pools">
        {report.pools.map((pool) => (
          <li key={pool.id} className="orrery-machine__row">
            <span className={`${nameClass(pool)} orrery-truncate`} title={pool.id}>
              {poolLabel(pool)}
            </span>
            <Text style="caption" className="orrery-machine__question orrery-truncate">
              {poolSummary(pool, report.inUse)}
            </Text>
          </li>
        ))}
      </ul>
      <ul className="orrery-machine__list" aria-label="Pool members">
        {rows.map((row) => (
          <li key={row.id} className="orrery-machine__row">
            <span className={`${nameClass(row)} orrery-truncate`} title={row.id}>
              {poolLabel(row)}
            </span>
            <Text style="caption" className="orrery-machine__question orrery-truncate" title={membershipText(row)}>
              {membershipText(row)}
            </Text>
            <Text style="caption" className="orrery-machine__console orrery-truncate">
              {memberUseText(row)}
            </Text>
          </li>
        ))}
      </ul>
      <Text style="caption" as="p" className="orrery-machine__hint">
        {USE_NOTE}
      </Text>
      <div className="orrery-machine__facts">
        <Text style="caption">
          Seen from this daemon <Time at={new Date(report.asOf)} show="relative" />
        </Text>
        <Button
          size="sm"
          tone="ghost"
          onClick={check}
          disabled={reading}
          {...(reading ? { disabledReason: "Reading" } : {})}
        >
          {reading ? "Reading…" : "Check again"}
        </Button>
      </div>
    </div>
  );
}
