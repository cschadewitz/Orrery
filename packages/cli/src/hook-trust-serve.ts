/**
 * Hooks (#1934, experimental flag `hooks`; docs/hooks.md): the daemon's hook trust, wired by
 * `orrery serve` only while the flag is on. With it off nothing here is constructed and the
 * store's `hooks` directory is never opened.
 *
 * Every generation the daemon loads or applies is reviewed against the trust store: each hook
 * that is not trusted, added or edited ones and edited originals included, is logged as an
 * attention item (`HookTrustAttention`). Nothing here grants trust: `config.apply` never does,
 * whoever applies, and a hook stays pending until the owner trusts exactly the definition and
 * program they reviewed (`orrery hooks trust`).
 *
 * The hook reads (#1938) are built over the same store: `hooksSource` gives `orrery serve` what the
 * daemon's `hooks.list` and `hooks.get` read, read-only like everything else here.
 *
 * The owner's acts (#1944, protocol 2.132-2.134) are offered beside them: `hooks.trust` and
 * `hooks.revoke` on this same store and `hooks.deliveries.retry` on the store's hook journal. The
 * daemon keeps them only when it has `control`, never `--read-only`. Live dispatch and the hook
 * gates (#1950) are wired beside these by `hook-dispatch-serve.ts`, over this same store and journal.
 *
 * `hooks.test` is offered only where live dispatch is wired (`hook-dispatch-serve.ts`): its test
 * source carries the authoritative writable-roots resolver, and `hooksSource` takes it. Without one
 * (`--read-only`), the method is not in serve's table.
 */
import { featureEnabled, type OrreryConfig, type WorkflowDefinition, type Logger } from "@orrery/core";
import { HookTrustAttention, type HooksModel, type HooksModelOptions, type HooksTestSource } from "@orrery/daemon";
import { openHookJournal, openHookTrustStore, type HookJournal, type HookTrustStore } from "@orrery/store";
import { hookServerDefinition } from "./hook-mcp-serve.js";
import { storePrivacy } from "./store-privacy.js";

interface ServedApp {
  readonly configDir: string;
  readonly logger: Logger;
  readonly generations: {
    readonly current: {
      readonly snapshot: { readonly config: OrreryConfig };
      readonly workflows: { list(): WorkflowDefinition[] };
    };
    onChange(listener: () => void): () => void;
  };
}

export interface DaemonHookTrust {
  readonly store: HookTrustStore;
  /** The store's hook journal: one instance for the reads, the acts and live dispatch (#1950). */
  readonly journal: HookJournal;
  readonly attention: HookTrustAttention;
  /** Review the active generation now and after every change. */
  start(): void;
  /**
   * The hook reads (#1938, protocol 2.130) over the active generation, this trust store and the
   * store's hook journal. `hooks.changed` is said for each generation the daemon activates.
   * `hooks.test` is offered only with `test`, live dispatch's source (#1944).
   */
  hooksSource(test?: HooksTestSource): HooksModelOptions & { onModel: (model: HooksModel) => void };
}

/** The daemon's hook trust for the store at `storeDir`, or `undefined` with the flag off. */
export function daemonHookTrust(app: ServedApp, storeDir: string): DaemonHookTrust | undefined {
  if (!featureEnabled("hooks")) return undefined;
  const privacy = storePrivacy();
  const store = openHookTrustStore(storeDir, {
    ...(privacy ? { privacy } : {}),
    // As the active generation defines it: a server changed since ends trust in the hooks that use it.
    serverDefinition: (server) => hookServerDefinition(app.generations.current.snapshot.config, server),
  });
  const attention = new HookTrustAttention({ store, configDir: app.configDir, logger: app.logger });
  const review = () => {
    const { snapshot, workflows } = app.generations.current;
    attention.review({ config: snapshot.config, workflows: workflows.list() }).catch((error: unknown) =>
      app.logger.warn("hook trust could not be reviewed; no hook runs until it can be", {
        error: (error as Error).message,
      }),
    );
  };
  const journal = openHookJournal(storeDir);
  return {
    store,
    journal,
    attention,
    start() {
      review();
      app.generations.onChange(review);
    },
    hooksSource(test) {
      return {
        generation: () => {
          const { snapshot, workflows } = app.generations.current;
          return { config: snapshot.config, workflows: workflows.list() };
        },
        configDir: app.configDir,
        trust: store,
        journal,
        // `test` only from live dispatch, whose writable-roots resolver is authoritative (#1944).
        acts: { store, journal, ...(test ? { test } : {}) },
        onModel: (model) => {
          app.generations.onChange(() => model.changed());
          // A trust or revoke through the daemon (#1944) settles or raises attention items now.
          model.changes.onChange(review);
        },
      };
    },
  };
}
