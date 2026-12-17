/**
 * Hooks (#1934, incubating flag `hooks`; docs/hooks.md): the daemon's hook trust, wired by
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
 * `hooks.test` is still not offered by `orrery serve`. Dispatch now has a writable-roots resolver
 * (`SessionRoots` with the generations' configuration roots), but it knows only the sessions this
 * process opened; a test is run on demand by a person, outside any run, and offering it is its own
 * reviewed change. No test source is given, so the method is not in serve's table.
 */
import { featureEnabled, type OrreryConfig, type WorkflowDefinition, type Logger } from "@orrery/core";
import { HookTrustAttention, type HooksModel, type HooksModelOptions } from "@orrery/daemon";
import { openHookJournal, openHookTrustStore, type HookJournal, type HookTrustStore } from "@orrery/store";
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
   */
  hooksSource(): HooksModelOptions & { onModel: (model: HooksModel) => void };
}

/** The daemon's hook trust for the store at `storeDir`, or `undefined` with the flag off. */
export function daemonHookTrust(app: ServedApp, storeDir: string): DaemonHookTrust | undefined {
  if (!featureEnabled("hooks")) return undefined;
  const privacy = storePrivacy();
  const store = openHookTrustStore(storeDir, privacy ? { privacy } : {});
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
    hooksSource() {
      return {
        generation: () => {
          const { snapshot, workflows } = app.generations.current;
          return { config: snapshot.config, workflows: workflows.list() };
        },
        configDir: app.configDir,
        trust: store,
        journal,
        // No `test`: without the authoritative writable-roots resolver `hooks.test` is not offered.
        acts: { store, journal },
        onModel: (model) => {
          app.generations.onChange(() => model.changed());
          // A trust or revoke through the daemon (#1944) settles or raises attention items now.
          model.changes.onChange(review);
        },
      };
    },
  };
}
