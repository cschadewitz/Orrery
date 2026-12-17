/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): replaying one durable log
 * from a cursor.
 *
 * A replay reads the whole log and folds it from its first record, exactly as the live bus does,
 * and returns the deliveries after `after`. Because every mapper is a pure fold of the log, a
 * replay is the same however often and whenever it is made, and equal to what the live bus
 * delivered for the same records: a consumer that kept its last cursor resumes after a restart
 * with neither a gap nor a repeat. (A memory journal a purge rewrote replays without the purged
 * entry's events; see `memory-records.ts`.)
 *
 * The daemon's own records are not durable and cannot be replayed (`daemon-records.ts`).
 */
import type { EventStore, MemoryJournal, PlanJournal } from "@orrery/store";
import { compareCursors, sameLog, type LifecycleCursor, type LifecycleDelivery, type LifecycleLog } from "./cursor.js";
import { recordDeliveries, type LifecycleRefusal } from "./deliveries.js";
import { mapMemoryEvent, MemoryLifecycleFold } from "./memory-records.js";
import { mapPlanEvent } from "./plan-records.js";
import { mapRunEvent, RunLifecycleFold } from "./run-events.js";

/** The durable logs a replay reads. A source left out cannot be replayed. */
export interface LifecycleReplaySources {
  readonly events: Pick<EventStore, "read">;
  readonly plans?: Pick<PlanJournal, "read"> | undefined;
  readonly memory?: Pick<MemoryJournal, "read"> | undefined;
}

/**
 * Every delivery of `log` after `after` (all of them when absent), in order. Throws for a cursor
 * of another log, for a source this replay was not given, and for a log that does not fold (a
 * record out of sequence): a consumer is never handed a stream with a hole in it.
 */
export async function replayLifecycle(
  sources: LifecycleReplaySources,
  log: LifecycleLog,
  after?: LifecycleCursor,
  refused?: (refusal: LifecycleRefusal) => void,
): Promise<LifecycleDelivery[]> {
  if (after && !sameLog(after, log))
    throw new Error(`a cursor of ${after.source}:${after.key} cannot resume ${log.source}:${log.key}`);
  const out: LifecycleDelivery[] = [];
  const keep = (deliveries: LifecycleDelivery[]) => {
    for (const delivery of deliveries) if (!after || compareCursors(delivery.cursor, after) > 0) out.push(delivery);
  };
  switch (log.source) {
    case "run": {
      const fold = new RunLifecycleFold(log.key);
      for (const record of await sources.events.read(log.key))
        keep(recordDeliveries("run", log.key, record.seq, mapRunEvent(fold, record), refused));
      break;
    }
    case "plan": {
      if (!sources.plans) throw new Error("no plan journal to replay");
      let seq = -1;
      for (const record of await sources.plans.read(log.key)) {
        if (record.seq !== ++seq) throw new Error(`plan ${log.key}: record ${record.seq} read after record ${seq - 1}`);
        keep(recordDeliveries("plan", log.key, record.seq, mapPlanEvent(record), refused));
      }
      break;
    }
    case "memory": {
      if (!sources.memory) throw new Error("no memory journal to replay");
      const fold = new MemoryLifecycleFold(log.key);
      for (const record of await sources.memory.read(log.key))
        keep(recordDeliveries("memory", log.key, record.seq, mapMemoryEvent(fold, record), refused));
      break;
    }
  }
  return out;
}
