/** `api.plan` and `ctx.plan` in the plugin host: the plan service is in the Rust daemon, and each call goes there. */
import { systemClock, type Logger, type SignalExtractor } from "@orrery/core";
import type { PlanDefaults, PlanService } from "@orrery/engine";
import { notSupported, type DaemonLink } from "./rpc.js";

/** What only `orrery trackers` uses, in its own process. The Rust daemon's plan service has none of it. */
type CommandLineOnly = "addWorkItem" | "bindWaitingFor";

/** The methods of `PlanService` a plugin may call: all others that are public and answer with a promise. */
type PlanMethod = Exclude<
  {
    [K in keyof PlanService]: PlanService[K] extends (...args: never[]) => Promise<unknown> ? K : never;
  }[keyof PlanService],
  CommandLineOnly
>;

const METHODS: Record<PlanMethod, true> = {
  ensurePlan: true,
  getPlan: true,
  requirePlan: true,
  listPlans: true,
  updatePlan: true,
  linkRequest: true,
  planForRun: true,
  snapshot: true,
  journalOf: true,
  findItem: true,
  requireItem: true,
  registerWorkItems: true,
  updateWorkItem: true,
  deferWorkItem: true,
  clearDeferral: true,
  recordProduced: true,
  addDependency: true,
  resolveDependency: true,
  evaluateDependenciesOf: true,
  reconcile: true,
  upsertRisk: true,
  updateRisk: true,
  upsertDecision: true,
  evaluateDecision: true,
  reopenDecision: true,
  schedule: true,
  compactSchedule: true,
  explain: true,
  agentSlotWaits: true,
  upstreamContext: true,
  ingestArtifact: true,
  onArtifactRecorded: true,
  onRunFinished: true,
  onWorkItemsProjected: true,
};

export interface PlanClient {
  service: PlanService;
  /** What plugins registered, in order: the daemon knows each by its place here. */
  extractors: readonly SignalExtractor[];
  /** From now on `addSignalExtractor` is refused. */
  seal(): void;
}

export function planClient(link: DaemonLink, defaults: PlanDefaults, logger: Logger): PlanClient {
  const extractors: SignalExtractor[] = [];
  // Using the TypeScript plan service changes it (its locks and the stores' caches), which binds the
  // generations of a plugin that does so while it registers to this boot (`captureRuntimeObjects`).
  // This change stands for those.
  const used = new Set<string>();
  let sealed = false;
  const methods = Object.fromEntries(
    Object.keys(METHODS).map((method) => [
      method,
      async (...args: unknown[]) => {
        used.add(method);
        return link.call("plan", { method, args });
      },
    ]),
  ) as unknown as Pick<PlanService, PlanMethod>;
  const service = {
    clock: { ...systemClock },
    logger,
    defaults,
    used,
    ...methods,
    addSignalExtractor(extractor: SignalExtractor) {
      if (sealed) throw notSupported("adding a signal extractor after the daemon has started");
      extractors.push(extractor);
    },
  };
  return {
    // The loader puts its own function in place of `addSignalExtractor` before it loads a plugin.
    service: unchangeable(service, "addSignalExtractor") as unknown as PlanService,
    extractors,
    seal: () => void (sealed = true),
  };
}

/**
 * `target`, where every change is refused, also in the objects it holds: the service that works is
 * the daemon's, which would never see one. The property `once` may be replaced one time.
 */
function unchangeable<T extends object>(target: T, once?: string): T {
  const refuse = (): never => {
    throw notSupported("changing the plan service (api.plan) in place");
  };
  for (const [key, value] of Object.entries(target))
    if (typeof value === "object" && value !== null && !(value instanceof Set))
      Reflect.set(target, key, unchangeable(value as object));
  let replaceable = once;
  return new Proxy(target, {
    set(object, key, value) {
      if (key !== replaceable) refuse();
      replaceable = undefined;
      return Reflect.set(object, key, value);
    },
    defineProperty: refuse,
    deleteProperty: refuse,
    setPrototypeOf: refuse,
  });
}
