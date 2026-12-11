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
 * `hooks.revoke` on this same store, `hooks.deliveries.retry` on the store's hook journal, and
 * `hooks.test` with process slots of `hooks.limits.maxConcurrent`, this host's containment and no
 * recorded events (no run context for an envelope is served yet). The daemon keeps them only when
 * it has `control`, never `--read-only`. Nothing here starts the dispatcher: live hook dispatch
 * stays off in `orrery serve`.
 */
import {
  featureEnabled,
  HOOK_CONFIG_DEFAULTS,
  type OrreryConfig,
  type WorkflowDefinition,
  type Logger,
} from "@orrery/core";
import { hookProcessSlots } from "@orrery/agents";
import type { HookEnvelopeDaemon } from "@orrery/engine";
import { HookTrustAttention, type HooksModel, type HooksModelOptions } from "@orrery/daemon";
import { openHookJournal, openHookTrustStore, type HookTrustStore } from "@orrery/store";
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
  readonly attention: HookTrustAttention;
  /** Review the active generation now and after every change. */
  start(): void;
  /**
   * The hook reads (#1938, protocol 2.130) over the active generation, this trust store and the
   * store's hook journal. `hooks.changed` is said for each generation the daemon activates.
   */
  hooksSource(options: { daemon: HookEnvelopeDaemon }): HooksModelOptions & { onModel: (model: HooksModel) => void };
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
  return {
    store,
    attention,
    start() {
      review();
      app.generations.onChange(review);
    },
    hooksSource({ daemon }) {
      const journal = openHookJournal(storeDir);
      const limits = app.generations.current.snapshot.config.hooks?.limits;
      return {
        generation: () => {
          const { snapshot, workflows } = app.generations.current;
          return { config: snapshot.config, workflows: workflows.list() };
        },
        configDir: app.configDir,
        trust: store,
        journal,
        acts: {
          store,
          journal,
          test: {
            slots: hookProcessSlots(limits?.maxConcurrent ?? HOOK_CONFIG_DEFAULTS.limits.maxConcurrent),
            daemon,
          },
        },
        onModel: (model) => {
          app.generations.onChange(() => model.changed());
          // A trust or revoke through the daemon (#1944) settles or raises attention items now.
          model.changes.onChange(review);
        },
      };
    },
  };
}
