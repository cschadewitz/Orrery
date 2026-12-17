/**
 * Hooks (#1934, experimental flag `hooks`; docs/hooks.md): the untrusted hooks the owner should
 * see. Each time a configuration generation is loaded or applied, every enabled hook it declares
 * in a counted source (the configuration's own, and its workflows' and nodes') is checked
 * against the trust store, which re-reads and re-digests each original program. A hook that is
 * not trusted, whether never trusted, revoked, or edited since it was trusted, becomes an
 * attention item: a warning naming the hook's reference and why, logged once per item, and kept
 * in `items()` for the surfaces that show it (protocol 2.132-2.134, #1944; the app, #1946).
 * Nothing here writes to the store, and nothing here can make a hook run.
 */
import {
  daemonHooks,
  hookSources,
  workflowHooks,
  type DeclaredHook,
  type Logger,
  type OrreryConfig,
  type WorkflowDefinition,
} from "@orrery/core";
import type { HookTrustStore, HookUntrustedReason } from "@orrery/store";
import { hookTrustContext } from "./hook-trust.js";

export interface HookTrustAttentionItem {
  readonly ref: string;
  readonly reason: HookUntrustedReason;
}

export interface HookTrustAttentionOptions {
  readonly store: HookTrustStore;
  /** The configuration file's directory, for `${ORRERY_CONFIG_DIR}` and `${ORRERY_HOOKS_DIR}`. */
  readonly configDir: string;
  readonly logger?: Logger | undefined;
}

/** The hooks of `config` and `workflows` that could run: enabled, in a counted source. */
export function reviewedHooks(config: OrreryConfig, workflows: readonly WorkflowDefinition[]): DeclaredHook[] {
  const sources = new Set(hookSources(config.hooks));
  return [...daemonHooks(config), ...workflows.flatMap((workflow) => workflowHooks(workflow))].filter(
    (hook) => sources.has(hook.origin.scope) && hook.definition.enabled !== false,
  );
}

export class HookTrustAttention {
  private current: readonly HookTrustAttentionItem[] = [];

  constructor(private readonly options: HookTrustAttentionOptions) {}

  /** The attention items of the last review. */
  items(): readonly HookTrustAttentionItem[] {
    return this.current;
  }

  /** Check every hook of a loaded generation; log each item not already raised. */
  async review(snapshot: {
    readonly config: OrreryConfig;
    readonly workflows: readonly WorkflowDefinition[];
  }): Promise<readonly HookTrustAttentionItem[]> {
    const hooks = reviewedHooks(snapshot.config, snapshot.workflows);
    const { variables } = hookTrustContext(snapshot.config, this.options.configDir);
    const items: HookTrustAttentionItem[] = [];
    for (const check of await this.options.store.review(hooks, variables))
      if (!check.trusted) items.push({ ref: check.ref, reason: check.reason });
    const raised = new Set(this.current.map((item) => `${item.ref}\n${item.reason}`));
    for (const item of items)
      if (!raised.has(`${item.ref}\n${item.reason}`))
        this.options.logger?.warn(
          `hook ${item.ref} is not trusted (${item.reason}); it will not run until the owner trusts it with orrery hooks trust ${item.ref}`,
          { hook: item.ref, reason: item.reason },
        );
    this.current = items;
    return items;
  }
}
