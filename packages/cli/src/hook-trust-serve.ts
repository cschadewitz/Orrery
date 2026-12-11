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
 */
import { featureEnabled, type OrreryConfig, type WorkflowDefinition, type Logger } from "@orrery/core";
import { HookTrustAttention } from "@orrery/daemon";
import { openHookTrustStore, type HookTrustStore } from "@orrery/store";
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
  };
}
