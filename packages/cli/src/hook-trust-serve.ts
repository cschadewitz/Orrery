/**
 * Hooks (#1934, incubating flag `hooks`; docs/hooks.md): the daemon's hook trust, wired by
 * `orrery serve` only while the flag is on. With it off nothing here is constructed and the
 * store's `hooks` directory is never opened.
 *
 * - `config.apply` by a principal holding `hooks.trust` trusts the hooks the apply added or
 *   changed, audited to the daemon's audit log (`trustAppliedHooks`).
 * - Every generation the daemon loads or applies is reviewed against the trust store: each hook
 *   that is not trusted, edited originals included, is logged as an attention item
 *   (`HookTrustAttention`).
 */
import { featureEnabled, type OrreryConfig, type WorkflowDefinition, type Logger } from "@orrery/core";
import { HookTrustAttention, trustAppliedHooks, type AuditSink, type ConfigModelOptions } from "@orrery/daemon";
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
  /** `ConfigModelOptions.hookTrust`: trusts nothing until `start` has given it an audit log. */
  readonly configHookTrust: NonNullable<ConfigModelOptions["hookTrust"]>;
  /** Review the active generation now and after every change; audit to `audit`. */
  start(audit: AuditSink | undefined): void;
}

/** The daemon's hook trust for the store at `storeDir`, or `undefined` with the flag off. */
export function daemonHookTrust(app: ServedApp, storeDir: string): DaemonHookTrust | undefined {
  if (!featureEnabled("hooks")) return undefined;
  const privacy = storePrivacy();
  const store = openHookTrustStore(storeDir, privacy ? { privacy } : {});
  const attention = new HookTrustAttention({ store, configDir: app.configDir, logger: app.logger });
  let audit: AuditSink | undefined;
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
    configHookTrust: (previous, next, actor) =>
      audit
        ? trustAppliedHooks(actor.principal, previous, next, app.configDir, {
            store,
            audit,
            transport: actor.transport,
          })
        : Promise.resolve([]),
    start(sink) {
      audit = sink;
      review();
      app.generations.onChange(review);
    },
  };
}
