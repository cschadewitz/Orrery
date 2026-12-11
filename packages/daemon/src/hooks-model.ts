/**
 * Hooks over the daemon (#1938, protocol 2.130; incubating flag `hooks`, docs/hooks.md): the reads
 * `hooks.list` and `hooks.get`, and the change seam behind `hooks.changed`.
 *
 * A view is built afresh on each read from three things the daemon already holds: the active
 * configuration generation (which hooks are declared, and where), the trust store (`check`, which
 * re-reads and re-digests each original program and never writes), and the hook journal (each
 * hook's most recent delivery). It carries the handler's kind, never a command's program,
 * arguments or environment or an `http` handler's address, headers or key, and from the journal
 * only ids, states, attempt numbers and fixed reason codes, which is all the journal holds.
 *
 * Nothing here writes, and nothing here can make a hook run. Constructed only with the flag on, so
 * with it off the methods are not in the table and answer as unknown methods do.
 */
import {
  daemonHooks,
  hookEvents,
  hookSources,
  workflowHooks,
  type DeclaredHook,
  type OrreryConfig,
  type WorkflowDefinition,
} from "@orrery/core";
import type { HookDelivery, HookJournal, HookTrustStore } from "@orrery/store";
import type {
  HookLastOutcome,
  HookTrustView,
  HookView,
  HooksGetParams,
  HooksGetResult,
  HooksListParams,
  HooksListResult,
} from "@orrery/protocol";
import { hookTrustContext } from "./hook-trust.js";

/** Tells a subscriber the hooks a client would read may have changed. */
export interface HooksChangeSource {
  onChange(listener: (change: { at: string }) => void): () => void;
}

export interface HooksModelOptions {
  /** The active configuration generation: its configuration and workflows. */
  generation: () => { readonly config: OrreryConfig; readonly workflows: readonly WorkflowDefinition[] };
  /** The configuration file's directory, for `${ORRERY_CONFIG_DIR}` and `${ORRERY_HOOKS_DIR}`. */
  configDir: string;
  trust: Pick<HookTrustStore, "check">;
  /** The hook journal; absent, no view has a last outcome. */
  journal?: Pick<HookJournal, "list" | "deliveries"> | undefined;
  now?: () => string;
}

export interface HooksModel {
  list(params: HooksListParams): Promise<HooksListResult>;
  get(params: HooksGetParams): Promise<HooksGetResult>;
  /** The seam `hooks.changed` is sent from. */
  readonly changes: HooksChangeSource;
  /** Say that the hooks may have changed: a generation activated, trust changed, a delivery moved. */
  changed(at?: string): void;
}

/** Every hook the generation declares, in scope then declaration order, whatever `sources` counts. */
function declaredHooks(config: OrreryConfig, workflows: readonly WorkflowDefinition[]): DeclaredHook[] {
  return [...daemonHooks(config), ...workflows.flatMap((workflow) => workflowHooks(workflow))];
}

/** Each hook's most recent delivery, by reference. */
async function lastDeliveries(
  journal: Pick<HookJournal, "list" | "deliveries"> | undefined,
): Promise<Map<string, HookDelivery>> {
  const last = new Map<string, HookDelivery>();
  if (!journal) return last;
  for (const journalId of await journal.list()) {
    let deliveries: HookDelivery[];
    try {
      deliveries = await journal.deliveries(journalId);
    } catch {
      // A journal that cannot be read (damaged) costs its own hooks their last outcome, nothing more.
      continue;
    }
    for (const delivery of deliveries) {
      const seen = last.get(delivery.hook.ref);
      if (!seen || delivery.updatedAt >= seen.updatedAt) last.set(delivery.hook.ref, delivery);
    }
  }
  return last;
}

function outcomeOf(delivery: HookDelivery): HookLastOutcome {
  return {
    deliveryId: delivery.deliveryId,
    event: delivery.event,
    state: delivery.state,
    ...(delivery.reason === undefined ? {} : { reasonCode: delivery.reason }),
    attempts: delivery.attempts,
    ...(delivery.runId === undefined ? {} : { runId: delivery.runId }),
    ...(delivery.stepRunId === undefined ? {} : { stepRunId: delivery.stepRunId }),
    at: delivery.updatedAt,
  };
}

export function hooksModel(options: HooksModelOptions): HooksModel {
  const now = options.now ?? (() => new Date().toISOString());
  const listeners = new Set<(change: { at: string }) => void>();

  async function views(filter: (hook: DeclaredHook) => boolean): Promise<HookView[]> {
    const { config, workflows } = options.generation();
    const hooks = declaredHooks(config, workflows).filter(filter);
    if (!hooks.length) return [];
    const counted = new Set(hookSources(config.hooks));
    const { variables } = hookTrustContext(config, options.configDir);
    const last = await lastDeliveries(options.journal);
    const out: HookView[] = [];
    for (const hook of hooks) {
      let trust: HookTrustView;
      try {
        const check = await options.trust.check(hook, variables);
        trust = check.trusted ? { state: "trusted" } : { state: "untrusted", reason: check.reason };
      } catch {
        trust = { state: "unknown" };
      }
      const { origin, definition } = hook;
      const delivery = last.get(hook.ref);
      out.push({
        hookRef: hook.ref,
        hookId: definition.id,
        scope: origin.scope,
        source: hook.sourceId,
        ...(origin.scope === "daemon" ? {} : { workflowId: origin.workflowId }),
        ...(origin.scope === "node" ? { nodeId: origin.nodeId } : {}),
        events: [...hookEvents(definition)],
        // Validated at load against each event's matcher: every field a pattern or a list of them.
        ...(definition.match === undefined ? {} : { match: definition.match as Record<string, string | string[]> }),
        handler: definition.command ? "command" : "http",
        enabled: definition.enabled !== false,
        counted: counted.has(origin.scope),
        trust,
        ...(delivery ? { lastOutcome: outcomeOf(delivery) } : {}),
      });
    }
    return out;
  }

  return {
    async list(params) {
      const asOf = now();
      const hooks = await views(
        (hook) =>
          (params.scope === undefined || hook.origin.scope === params.scope) &&
          (params.event === undefined || hookEvents(hook.definition).includes(params.event)) &&
          (params.workflowId === undefined ||
            (hook.origin.scope !== "daemon" && hook.origin.workflowId === params.workflowId)),
      );
      return { hooks, asOf };
    },
    async get(params) {
      const asOf = now();
      const [hook] = await views((candidate) => candidate.ref === params.hookRef);
      return { hook: hook ?? null, asOf };
    },
    changes: {
      onChange(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    changed(at = now()) {
      for (const listener of [...listeners])
        try {
          listener({ at });
        } catch {
          // A subscriber's failure is its own.
        }
    },
  };
}
