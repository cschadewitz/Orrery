/**
 * Hooks over the daemon (#1938, protocol 2.130; experimental flag `hooks`, docs/hooks.md): the reads
 * `hooks.list` and `hooks.get`, and the change seam behind `hooks.changed`.
 *
 * A view is built afresh on each read from three things the daemon already holds: the active
 * configuration generation (which hooks are declared, and where), the trust store (`check`, which
 * re-reads and re-digests each original program and never writes), and the hook journal (each
 * hook's most recent delivery). It carries the handler's kind, never a command's program,
 * arguments or environment or an `http` handler's address, headers or key, and from the journal
 * only ids, states, attempt numbers and fixed reason codes, which is all the journal holds.
 *
 * The reads write nothing and can make no hook run. Constructed only with the flag on, so with it
 * off the methods are not in the table and answer as unknown methods do.
 *
 * The owner's acts (#1944, protocol 2.132-2.134) are here too, present only when the daemon gives
 * `acts` (never on `--read-only`): `trust` and `revoke` through `trustHookAs` and `revokeHookAs`
 * (owner-only `hooks.trust`, audited by reference and digests, never trusting more than was
 * reviewed), `test` through `testHook` (`@orrery/engine`: the delivery's own launch checks, runner
 * and containment, nothing recorded or applied; only with an authoritative writable-roots resolver,
 * `HooksTestSource.roots`, and without one `hooks.test` is not in the method table), and `retry`, which reopens a `failed` delivery in
 * the journal under its own id. `deliveries` is a read, filtered by the caller's run visibility
 * exactly as a last outcome is. Each act that changes something says `changed`.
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
import { hookHandlerKind, OrreryError } from "@orrery/core";
import { HOOK_DELIVERY_ATTEMPTS, type HookDelivery, type HookJournal, type HookTrustStore } from "@orrery/store";
import { testHook, type HookTestEvent, type HookTestOptions } from "@orrery/engine";
import type {
  HookDeliveryView,
  HooksDeliveriesListParams,
  HooksDeliveriesListResult,
  HooksDeliveriesRetryParams,
  HooksDeliveriesRetryResult,
  HooksRevokeParams,
  HooksRevokeResult,
  HooksTestParams,
  HooksTestResult,
  HooksTrustParams,
  HooksTrustResult,
  HookLastOutcome,
  HookTrustView,
  HookView,
  HooksGetParams,
  HooksGetResult,
  HooksListParams,
  HooksListResult,
} from "@orrery/protocol";
import { hookTrustContext, revokeHookAs, trustHookAs, type HookTrustActs } from "./hook-trust.js";
import type { Principal } from "./auth/principal.js";

/**
 * A matcher as a view shows it. Validated at load against its event's: every field is a pattern or a list of
 * them, but for `followUp`, which is `true` or `false` and is shown as that word.
 */
function matchView(match: object): NonNullable<HookView["match"]> {
  const shown = (value: string | string[] | boolean) => (typeof value === "boolean" ? String(value) : value);
  return Object.fromEntries(Object.entries(match).map(([field, value]) => [field, shown(value)]));
}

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
  /**
   * The owner's acts (#1944): absent, `trust`, `revoke`, `test` and `retry` refuse and the daemon
   * does not list them. Never given to a `--read-only` daemon.
   */
  acts?: HooksActsSource | undefined;
  now?: () => string;
}

/** What the owner's acts need beyond the reads. */
export interface HooksActsSource {
  /** The trust store itself: `inspect` for the review, `trust` and `revoke` for the acts. */
  readonly store: Pick<HookTrustStore, "check" | "inspect" | "trust" | "revoke">;
  /** The journal `retry` reopens a delivery in; absent, `retry` refuses. */
  readonly journal?: Pick<HookJournal, "list" | "deliveries" | "reopen"> | undefined;
  /** What `hooks.test` runs with; absent, `test` refuses. */
  readonly test?: HooksTestSource | undefined;
}

/** What `hooks.test` runs with: the daemon's own slots, identity and (later) recorded events. */
export interface HooksTestSource extends Pick<
  HookTestOptions,
  "slots" | "daemon" | "secrets" | "containment" | "runner" | "rules" | "realPathOf"
> {
  /** The workspace root for the envelope; the configuration's, else its directory. */
  readonly workspaceRoot?: string | undefined;
  /**
   * Every directory agents can write now: the daemon's authoritative answer, the configuration's
   * roots and every live session's. There is no fallback to the configuration's roots: absent, the
   * daemon does not offer `hooks.test` (`HooksModel.testing` is false) and a call to `test` is
   * refused `HOOK_REFUSED` (`writable-roots-unavailable`) before anything starts, as is one whose
   * resolver throws.
   */
  readonly roots?: HookTestOptions["roots"] | undefined;
  /**
   * The lifecycle event at `seq` (`index`) of `runId`'s log and its run context, or `undefined`.
   * Absent: a recorded event is refused `event-unavailable`. With `roots`, that test's launch check
   * uses them instead of `roots` above: a recorded run's own refusal roots (its admitted
   * generation's with the daemon's), as its delivery would check.
   */
  readonly recorded?:
    ((runId: string, seq: number, index: number) => Promise<HookTestRecordedEvent | undefined>) | undefined;
  /** Stops a test run (the daemon stopping). */
  readonly signal?: AbortSignal | undefined;
}

/** A recorded event to test against, and the writable roots its own delivery would check. */
export interface HookTestRecordedEvent extends HookTestEvent {
  readonly roots?: HookTestOptions["roots"] | undefined;
}

/** Who acts, and where the audit line goes. */
export interface HookActor {
  readonly principal: Principal;
  readonly audit: HookTrustActs["audit"];
  readonly transport: HookTrustActs["transport"];
}

/**
 * Whether the caller may see a run, as the guard answers it (`planRunVisible`): absent for a
 * caller that sees every run. Hook definitions are configuration (`config.read`); a last outcome
 * is run activity, so a restricted caller sees one only from a run it may read, or from the
 * daemon's own journal, never from a plan or memory journal.
 */
export type HookRunVisibility = (runId: string) => Promise<boolean>;

export interface HooksModel {
  list(params: HooksListParams, runVisible?: HookRunVisibility): Promise<HooksListResult>;
  get(params: HooksGetParams, runVisible?: HookRunVisibility): Promise<HooksGetResult>;
  /** `hooks.deliveries.list` (2.134): a read, filtered by run visibility as a last outcome is. */
  deliveries(params: HooksDeliveriesListParams, runVisible?: HookRunVisibility): Promise<HooksDeliveriesListResult>;
  /** Whether the owner's acts are here (`HooksModelOptions.acts`). */
  readonly acting: boolean;
  /**
   * Whether `hooks.test` can run here: the acts, a test source and its authoritative writable-roots
   * resolver. False, the daemon leaves `hooks.test` out of its method table.
   */
  readonly testing: boolean;
  /** `hooks.trust` (2.132): the review without `reviewed`; exactly that trust with it. */
  trust(params: HooksTrustParams, actor: HookActor): Promise<HooksTrustResult>;
  /** `hooks.revoke` (2.132). */
  revoke(params: HooksRevokeParams, actor: HookActor): Promise<HooksRevokeResult>;
  /** `hooks.test` (2.133): run once, report, apply nothing. */
  test(params: HooksTestParams, runVisible?: HookRunVisibility): Promise<HooksTestResult>;
  /** `hooks.deliveries.retry` (2.134): a failed delivery back to pending under its own id. */
  retry(params: HooksDeliveriesRetryParams, runVisible?: HookRunVisibility): Promise<HooksDeliveriesRetryResult>;
  /** The seam `hooks.changed` is sent from. */
  readonly changes: HooksChangeSource;
  /** Say that the hooks may have changed: a generation activated, trust changed, a delivery moved. */
  changed(at?: string): void;
}

/** Every hook the generation declares, in scope then declaration order, whatever `sources` counts. */
function declaredHooks(config: OrreryConfig, workflows: readonly WorkflowDefinition[]): DeclaredHook[] {
  return [...daemonHooks(config), ...workflows.flatMap((workflow) => workflowHooks(workflow))];
}

/** Whether a restricted caller may see this delivery at all. */
async function deliveryVisible(delivery: HookDelivery, runVisible: HookRunVisibility): Promise<boolean> {
  if (delivery.runId !== undefined) return runVisible(delivery.runId);
  return delivery.cursor.source === "daemon";
}

/** Each hook's most recent delivery the caller may see, by reference. */
async function lastDeliveries(
  journal: Pick<HookJournal, "list" | "deliveries"> | undefined,
  runVisible: HookRunVisibility | undefined,
): Promise<Map<string, HookDelivery>> {
  const last = new Map<string, HookDelivery>();
  if (!journal) return last;
  const seen = new Map<string, boolean>();
  const visible = async (delivery: HookDelivery): Promise<boolean> => {
    if (!runVisible) return true;
    const key = delivery.runId ?? `\u0000${delivery.cursor.source}`;
    let answer = seen.get(key);
    if (answer === undefined) {
      try {
        answer = await deliveryVisible(delivery, runVisible);
      } catch {
        answer = false;
      }
      seen.set(key, answer);
    }
    return answer;
  };
  for (const journalId of await journal.list()) {
    let deliveries: HookDelivery[];
    try {
      deliveries = await journal.deliveries(journalId);
    } catch {
      // A journal that cannot be read (damaged) costs its own hooks their last outcome, nothing more.
      continue;
    }
    for (const delivery of deliveries) {
      const kept = last.get(delivery.hook.ref);
      if (kept && delivery.updatedAt < kept.updatedAt) continue;
      if (await visible(delivery)) last.set(delivery.hook.ref, delivery);
    }
  }
  return last;
}

function viewOf(delivery: HookDelivery): HookDeliveryView {
  const outcome = delivery.outcome;
  return {
    deliveryId: delivery.deliveryId,
    hookRef: delivery.hook.ref,
    hookId: delivery.hook.id,
    event: delivery.event,
    source: delivery.cursor.source,
    state: delivery.state,
    ...(delivery.reason === undefined ? {} : { reasonCode: delivery.reason }),
    attempts: delivery.attempts,
    ...(delivery.reopened ? { reopened: delivery.reopened } : {}),
    ...(delivery.runId === undefined ? {} : { runId: delivery.runId }),
    ...(delivery.stepRunId === undefined ? {} : { stepRunId: delivery.stepRunId }),
    openedAt: delivery.openedAt,
    updatedAt: delivery.updatedAt,
    ...(delivery.notBefore === undefined ? {} : { notBefore: delivery.notBefore }),
    ...(outcome?.completion === undefined ? {} : { completion: outcome.completion }),
    ...(outcome?.assurance === undefined ? {} : { assurance: outcome.assurance }),
    ...(outcome?.exitCode === undefined ? {} : { exitCode: outcome.exitCode }),
    ...(outcome?.durationMs === undefined ? {} : { durationMs: outcome.durationMs }),
  };
}

function refused(reason: string, details: Record<string, string> = {}): OrreryError {
  return new OrreryError("HOOK_REFUSED", `refused (${reason}); nothing was changed or run`, { reason, ...details });
}

/** Every delivery in `journal` the caller may see (all of them for `runVisible` absent). */
async function visibleDeliveries(
  journal: Pick<HookJournal, "list" | "deliveries">,
  runVisible: HookRunVisibility | undefined,
): Promise<HookDelivery[]> {
  const seen = new Map<string, boolean>();
  const out: HookDelivery[] = [];
  for (const journalId of await journal.list()) {
    let deliveries: HookDelivery[];
    try {
      deliveries = await journal.deliveries(journalId);
    } catch {
      continue;
    }
    for (const delivery of deliveries) {
      if (runVisible) {
        const key = delivery.runId ?? `\u0000${delivery.cursor.source}`;
        let answer = seen.get(key);
        if (answer === undefined) {
          try {
            answer = await deliveryVisible(delivery, runVisible);
          } catch {
            answer = false;
          }
          seen.set(key, answer);
        }
        if (!answer) continue;
      }
      out.push(delivery);
    }
  }
  return out;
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

  async function views(
    filter: (hook: DeclaredHook) => boolean,
    runVisible: HookRunVisibility | undefined,
  ): Promise<HookView[]> {
    const { config, workflows } = options.generation();
    const hooks = declaredHooks(config, workflows).filter(filter);
    if (!hooks.length) return [];
    const counted = new Set(hookSources(config.hooks));
    const { variables } = hookTrustContext(config, options.configDir);
    const last = await lastDeliveries(options.journal, runVisible);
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
        ...(definition.match === undefined ? {} : { match: matchView(definition.match) }),
        handler: hookHandlerKind(definition),
        enabled: definition.enabled !== false,
        counted: counted.has(origin.scope),
        trust,
        ...(delivery ? { lastOutcome: outcomeOf(delivery) } : {}),
      });
    }
    return out;
  }

  const acts = options.acts;
  const declared = (ref: string): { hook: DeclaredHook; config: OrreryConfig } => {
    const { config, workflows } = options.generation();
    const hook = declaredHooks(config, workflows).find((candidate) => candidate.ref === ref);
    if (!hook) throw refused("not-declared", { hookRef: ref });
    return { hook, config };
  };
  const acting = () => {
    if (!acts) throw new OrreryError("NOT_SUPPORTED", "this daemon does not act on hooks");
    return acts;
  };
  const changed = (at = now()) => {
    for (const listener of [...listeners])
      try {
        listener({ at });
      } catch {
        // A subscriber's failure is its own.
      }
  };

  return {
    acting: acts !== undefined,
    testing: typeof acts?.test?.roots === "function",
    async deliveries(params, runVisible) {
      const asOf = now();
      const limit = params.limit ?? 100;
      if (!options.journal) return { deliveries: [], truncated: false, asOf };
      // A run the caller cannot read lists nothing, as if it had no deliveries.
      if (params.runId !== undefined && runVisible && !(await runVisible(params.runId).catch(() => false)))
        return { deliveries: [], truncated: false, asOf };
      const found = (await visibleDeliveries(options.journal, runVisible))
        .filter(
          (delivery) =>
            (params.hookRef === undefined || delivery.hook.ref === params.hookRef) &&
            (params.runId === undefined || delivery.runId === params.runId) &&
            (params.state === undefined || delivery.state === params.state),
        )
        .sort((a, b) =>
          a.updatedAt === b.updatedAt ? a.deliveryId.localeCompare(b.deliveryId) : a.updatedAt < b.updatedAt ? 1 : -1,
        );
      return { deliveries: found.slice(0, limit).map(viewOf), truncated: found.length > limit, asOf };
    },
    async trust(params, actor) {
      const { store } = acting();
      const { hook, config } = declared(params.hookRef);
      const context = hookTrustContext(config, options.configDir);
      if (!params.reviewed) {
        // Step one: what trusting it would record. Trusts nothing, writes nothing.
        const review = await store.inspect({ hook, ...context });
        return {
          trusted: false,
          review: {
            hookRef: review.ref,
            definitionDigest: review.definitionDigest,
            ...(review.programPath === undefined ? {} : { programPath: review.programPath }),
            ...(review.programDigest === undefined ? {} : { programDigest: review.programDigest }),
            ...(review.interpreterPath === undefined ? {} : { interpreterPath: review.interpreterPath }),
          },
          asOf: now(),
        };
      }
      const reviewed = params.reviewed;
      const record = await trustHookAs(
        actor.principal,
        {
          hook,
          ...context,
          reviewed: {
            ref: hook.ref,
            definitionDigest: reviewed.definitionDigest,
            ...(reviewed.programDigest === undefined ? {} : { programDigest: reviewed.programDigest }),
            ...(reviewed.interpreterPath === undefined ? {} : { interpreterPath: reviewed.interpreterPath }),
          },
        },
        { store: store as HookTrustStore, audit: actor.audit, transport: actor.transport },
      );
      const asOf = now();
      changed(asOf);
      return {
        trusted: true,
        hookRef: record.ref,
        trustHash: record.trustHash,
        ...(record.programDigest === undefined ? {} : { programDigest: record.programDigest }),
        trustedAt: record.trustedAt,
        asOf,
      };
    },
    async revoke(params, actor) {
      const { store } = acting();
      // A hook no longer declared may still be revoked: its record is what ends.
      const revoked = await revokeHookAs(actor.principal, params.hookRef, {
        store: store as HookTrustStore,
        audit: actor.audit,
        transport: actor.transport,
      });
      const asOf = now();
      if (revoked) changed(asOf);
      return { hookRef: params.hookRef, revoked, asOf };
    },
    async test(params, runVisible) {
      const { store, test } = acting();
      if (!test) throw new OrreryError("NOT_SUPPORTED", "this daemon cannot run hook tests");
      const { hook, config } = declared(params.hookRef);
      let input: HookTestRecordedEvent | undefined;
      if (params.fixture) {
        const { event, run, step } = params.fixture;
        // The fixture's text is the caller's own: nothing of a run's is in it to redact.
        input = {
          event,
          ...(run
            ? { run: { run, ...(step ? { step } : {}), secrets: { redactSecrets: <T>(value: T): T => value } } }
            : {}),
        };
      } else if (params.recorded) {
        const { runId, seq, index } = params.recorded;
        // A run the caller cannot read is answered as one with no such event.
        const visible = runVisible ? await runVisible(runId).catch(() => false) : true;
        input = visible && test.recorded ? await test.recorded(runId, seq, index ?? 0) : undefined;
        if (!input) throw refused("event-unavailable", { hookRef: hook.ref });
      }
      if (!input) throw refused("event-invalid", { hookRef: hook.ref });
      const context = hookTrustContext(config, options.configDir);
      const workspace = config.workspace as { root?: string | undefined };
      // Only the authoritative resolver: absent or throwing, `testHook` refuses
      // `writable-roots-unavailable` before anything starts. Never the configuration's roots alone.
      const result = await testHook(hook, input, {
        trust: store,
        variables: context.variables,
        // A recorded event's own roots when it has them; a fixture's are the daemon's.
        roots: input.roots ?? test.roots,
        daemon: test.daemon,
        workspaceRoot: test.workspaceRoot ?? workspace.root ?? options.configDir,
        slots: test.slots,
        secrets: test.secrets,
        signal: test.signal,
        containment: test.containment,
        runner: test.runner,
        rules: test.rules,
        realPathOf: test.realPathOf,
      });
      return {
        hookRef: result.hookRef,
        deliveryId: result.deliveryId,
        event: result.event,
        matched: result.matched,
        outcome: result.outcome,
        ...(result.decision === undefined ? {} : { decision: result.decision as HooksTestResult["decision"] }),
        ...(result.reasonCode === undefined ? {} : { reasonCode: result.reasonCode }),
        completion: result.completion,
        ...(result.assurance === undefined ? {} : { assurance: result.assurance }),
        ...(result.containment === undefined ? {} : { containment: result.containment }),
        exitCode: result.exitCode,
        durationMs: result.durationMs,
        asOf: now(),
      };
    },
    async retry(params, runVisible) {
      const { journal } = acting();
      if (!journal) throw new OrreryError("NOT_SUPPORTED", "this daemon has no hook journal");
      const delivery = (await visibleDeliveries(journal, runVisible)).find(
        (candidate) => candidate.deliveryId === params.deliveryId,
      );
      if (!delivery) throw refused("delivery-unknown", { deliveryId: params.deliveryId });
      if (delivery.state !== "failed")
        throw new OrreryError("REVISION_STALE", `delivery ${delivery.deliveryId} is ${delivery.state}, not failed`, {
          deliveryId: delivery.deliveryId,
          state: delivery.state,
        });
      if (delivery.attempts >= HOOK_DELIVERY_ATTEMPTS)
        throw new OrreryError("REVISION_STALE", `delivery ${delivery.deliveryId} has no attempt left`, {
          deliveryId: delivery.deliveryId,
          attempts: delivery.attempts,
        });
      const written = await journal.reopen(delivery.journalId, delivery.deliveryId, {
        round: (delivery.reopened ?? 0) + 1,
        attempts: delivery.attempts,
      });
      const asOf = now();
      if (written.fresh) changed(asOf);
      return { delivery: viewOf(written.delivery), asOf };
    },
    async list(params, runVisible) {
      const asOf = now();
      const hooks = await views(
        (hook) =>
          (params.scope === undefined || hook.origin.scope === params.scope) &&
          (params.event === undefined || hookEvents(hook.definition).includes(params.event)) &&
          (params.workflowId === undefined ||
            (hook.origin.scope !== "daemon" && hook.origin.workflowId === params.workflowId)),
        runVisible,
      );
      return { hooks, asOf };
    },
    async get(params, runVisible) {
      const asOf = now();
      const [hook] = await views((candidate) => candidate.ref === params.hookRef, runVisible);
      return { hook: hook ?? null, asOf };
    },
    changes: {
      onChange(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    changed(at = now()) {
      changed(at);
    },
  };
}
