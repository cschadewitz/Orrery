/**
 * Hooks (#1937, incubating flag `hooks`; docs/hooks.md "Observe events"): the daemon's own
 * lifecycle records, published on the lifecycle bus by `orrery serve`. The bus exists only with
 * the flag on, so with it off nothing here publishes anything.
 *
 * - `daemon.started` once the daemon serves;
 * - `config.applied` for each configuration generation the daemon activates after that, with the
 *   generation's id and the saved file's revision, never its text;
 * - `daemon.stopping` when it is asked to stop, before it closes.
 *
 * `remote.changed` has its record type (`DaemonLifecycleRecord`) but no publisher yet: the
 * delegation route's reachability is not reported as a record.
 */
import type { LifecycleBus } from "@orrery/engine";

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
