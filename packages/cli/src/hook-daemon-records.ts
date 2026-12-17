/**
 * Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Observe events"): the daemon's own
 * lifecycle records, published on the lifecycle bus by `orrery serve`. The bus exists only with
 * the flag on, so with it off nothing here publishes anything.
 *
 * - `daemon.started` once the daemon serves;
 * - `config.applied` for each configuration generation the daemon activates after that, with the
 *   generation's id and the saved file's revision, never its text;
 * - `daemon.stopping` when it is asked to stop, before it closes.
 *
 * - `remote.changed` (#1947) when a remote this daemon delegates to became reachable or
 *   unreachable at a session open, or refused a delegated step (`remoteChangedRecord`, published by
 *   bootstrap from the delegating session factory's `onRemoteChanged`): the remote's id, its state
 *   and a fixed reason code, and the parent run for a refusal. Never an address, a message or
 *   anything the remote said.
 */
import type { RemoteChange } from "@orrery/daemon";
import type { DaemonLifecycleRecord, LifecycleBus } from "@orrery/engine";

interface ServedApp {
  readonly lifecycle?: Pick<LifecycleBus, "publishDaemon"> | undefined;
  readonly generations: {
    readonly current: { readonly snapshot: { readonly id: string; readonly savedRevision: string } };
    onChange(listener: () => void): () => void;
  };
}

export interface DaemonLifecycleRecords {
  /** Publish `daemon.stopping` and stop following generations. */
  stopping(): void;
}

/** Publish `daemon.started` now and `config.applied` per activated generation; `undefined` without a bus. */
export function publishDaemonLifecycle(
  app: ServedApp,
  now: () => string = () => new Date().toISOString(),
): DaemonLifecycleRecords | undefined {
  const bus = app.lifecycle;
  if (!bus) return undefined;
  bus.publishDaemon({ type: "daemon.started", at: now() });
  let generation = app.generations.current.snapshot.id;
  const stop = app.generations.onChange(() => {
    const { id, savedRevision } = app.generations.current.snapshot;
    if (id === generation) return;
    generation = id;
    bus.publishDaemon({ type: "config.applied", at: now(), generationId: id, revision: savedRevision });
  });
  let stopped = false;
  return {
    stopping() {
      if (stopped) return;
      stopped = true;
      stop();
      bus.publishDaemon({ type: "daemon.stopping", at: now() });
    },
  };
}

/** A remote's change (#1947) as the daemon's `remote.changed` record. */
export function remoteChangedRecord(
  change: RemoteChange,
  at: string = new Date().toISOString(),
): Extract<DaemonLifecycleRecord, { type: "remote.changed" }> {
  return {
    type: "remote.changed",
    at,
    remoteId: change.remoteId,
    state: change.state,
    ...(change.reasonCode !== undefined ? { reasonCode: change.reasonCode } : {}),
    ...(change.state === "refused" && change.runId !== undefined ? { runId: change.runId } : {}),
  };
}
