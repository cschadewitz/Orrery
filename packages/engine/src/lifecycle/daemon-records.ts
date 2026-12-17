/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): the daemon's own lifecycle
 * records, and the event each yields.
 *
 * These happen in the daemon's process rather than in a log: it started, it is stopping, it
 * activated a configuration generation, a remote it delegates to changed state. The daemon hands
 * one to the bus as it happens (`LifecycleBus.publishDaemon`). They are not durable here: the
 * hook journal (#1937) is where they are kept for observe hooks that must survive a restart.
 * Each record yields exactly one event, from the record alone.
 */
import type { HookPayload, LifecycleEvent } from "@orrery/core";
import { lifecycleEvent } from "./event.js";

export type DaemonLifecycleRecord =
  | { readonly type: "daemon.started"; readonly at: string }
  | { readonly type: "daemon.stopping"; readonly at: string }
  | ({ readonly type: "config.applied"; readonly at: string } & HookPayload<"config.applied">)
  | ({
      readonly type: "remote.changed";
      readonly at: string;
      /** The run and step a refused delegated step belonged to; absent for a remote's own state. */
      readonly runId?: string | undefined;
      readonly stepRunId?: string | undefined;
    } & HookPayload<"remote.changed">);

/** The one lifecycle event `record` yields. */
export function mapDaemonRecord(record: DaemonLifecycleRecord): LifecycleEvent[] {
  switch (record.type) {
    case "daemon.started":
      return [lifecycleEvent("daemon.started", record.at, {}, {})];
    case "daemon.stopping":
      return [lifecycleEvent("daemon.stopping", record.at, {}, {})];
    case "config.applied":
      return [
        lifecycleEvent(
          "config.applied",
          record.at,
          {},
          { generationId: record.generationId, revision: record.revision },
        ),
      ];
    case "remote.changed":
      return [
        lifecycleEvent(
          "remote.changed",
          record.at,
          { runId: record.runId, stepRunId: record.stepRunId },
          {
            remoteId: record.remoteId,
            state: record.state,
            ...(record.reasonCode === undefined ? {} : { reasonCode: record.reasonCode }),
          },
        ),
      ];
  }
}
