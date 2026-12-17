/**
 * Resource authorization: may this principal see this run, workflow, artifact or gate?
 *
 * Every rule reduces to two questions about a run's *root* - the run at the top of its
 * parent chain. Is the root's workflow in the principal's workflow scope, and (for an
 * `owned` principal) did this principal start the root? A child run, its steps, its events,
 * its artifacts and its gates are reachable exactly when its root is. That is the
 * inheritance rule. One root lends its readers to another, for reading only: a memory
 * consolidation run Orrery started for a request (#1402) carries that request's record, so it may be
 * read exactly by who may read the request's program run (its audience), never by its own workflow
 * or ownership. Reading it confers nothing else: acting on it (control, answers, releases) is for
 * an unrestricted principal alone, as for any run nobody owns. Nothing else is reachable through a
 * link that its own root would not grant.
 *
 * What a run *is* - its workflow, its parent and who started it - never changes once
 * `run.created` is written, so it is cached; who *owns* a root is read from `OwnershipStore`
 * every time, and must agree with the principal on the root's `run.created.actor` when the
 * log records one (#365). An unrestricted principal is never resolved at all: it can see
 * everything, so the guard passes its calls straight through and the models answer exactly as
 * they always have.
 */
import type { OrreryEvent } from "@orrery/core";
import { MEMORY_CONSOLIDATION_VAR } from "@orrery/engine";
import type { OwnershipStore } from "./ownership.js";
import { runsUnrestricted, workflowAllowed, type Principal } from "./principal.js";

export interface RunFacts {
  workflowId: string;
  parentRunId?: string | undefined;
  /** Whether `run.created` marks this run a dry run (#183); restricted artifact listings skip those (#367). */
  dryRun?: boolean | undefined;
  /** The verified principal on the run's `run.created.actor` (#365); absent on older logs. */
  startedBy?: string | undefined;
  /**
   * For a root nobody started by hand that consolidates a request (#1402): the request's program
   * run, whose readers alone may read this one. Only `run.created` says so, never a list row.
   */
  audienceRunId?: string | undefined;
}

/** The run a root Orrery started borrows its readers from, from its `run.created`; see `RunFacts`. */
export function audienceOf(created: Extract<OrreryEvent, { type: "run.created" }>): string | undefined {
  const p = created.payload;
  if (
    p.parentRunId !== undefined ||
    p.actor !== undefined ||
    p.origin !== undefined ||
    p.coordinator !== undefined ||
    p.collaboration !== undefined
  )
    return undefined;
  const launch = (p.vars as Record<string, unknown> | undefined)?.[MEMORY_CONSOLIDATION_VAR] as
    { runId?: unknown } | undefined;
  return typeof launch?.runId === "string" && launch.runId !== created.runId ? launch.runId : undefined;
}

/**
 * What resource checks need to know about the store. Stated structurally so tests can drive
 * it with a fixture; `orchestratorResolver` builds it from the engine.
 */
export interface ResourceResolver {
  /** A run's workflow and parent, from its `run.created`; `undefined` when there is no such run. */
  run(runId: string): Promise<RunFacts | undefined>;
  /** The run an *open* gate or permission ask belongs to. */
  inputRun(requestId: string): Promise<string | undefined>;
  /** The run an artifact belongs to. */
  artifactRun(artifactId: string): Promise<string | undefined>;
  /** The run holding a claim on a work item. */
  claimRun(workItemId: string): Promise<string | undefined>;
  /** Whether a workflow id is registered (an inline `parent::node` id is judged by its root). */
  workflowExists(workflowId: string): boolean;
  /**
   * A plan's id and key, looked up by either (#366); `undefined` when there is no such plan. A
   * resolver without it places no plan, so a plan-scoped principal sees none.
   */
  plan?(idOrKey: string): Promise<{ id: string; key: string } | undefined>;
}

/** The slice of `Orchestrator` the resolver reads. `Orchestrator` satisfies it as it stands. */
export interface ResolverSource {
  eventsRange(runId: string, range?: { limit?: number | undefined }): Promise<OrreryEvent[]>;
  pendingInputs(runId?: string): Promise<{ id: string; runId: string }[]>;
  stores: {
    artifacts: { get(id: string): Promise<{ producedBy: { runId: string } } | undefined> };
    claims: { get(workItemId: string): Promise<{ runId: string } | undefined> };
    plan?: {
      plans: {
        get(id: string): Promise<{ id: string; key: string } | undefined>;
        list(filter?: (p: { id: string; key: string }) => boolean): Promise<{ id: string; key: string }[]>;
      };
    };
  };
  workflows: { has(id: string): boolean };
  generations?: { current: { workflows: { has(id: string): boolean } } } | undefined;
}

export function orchestratorResolver(source: ResolverSource): ResourceResolver {
  return {
    async run(runId) {
      const [first] = await source.eventsRange(runId, { limit: 1 });
      if (!first || first.type !== "run.created") return undefined;
      return {
        workflowId: first.payload.workflowId,
        parentRunId: first.payload.parentRunId,
        ...(first.payload.dryRun ? { dryRun: true } : {}),
        startedBy: first.payload.actor?.principalId,
        ...(audienceOf(first) ? { audienceRunId: audienceOf(first) } : {}),
      };
    },
    async inputRun(requestId) {
      return (await source.pendingInputs()).find((r) => r.id === requestId)?.runId;
    },
    async artifactRun(artifactId) {
      return (await source.stores.artifacts.get(artifactId))?.producedBy.runId;
    },
    async claimRun(workItemId) {
      return (await source.stores.claims.get(workItemId))?.runId;
    },
    async plan(idOrKey) {
      const plans = source.stores.plan?.plans;
      if (!plans) return undefined;
      // The lookup `PlanService.getPlan` makes: by id, then by key.
      const found = (await plans.get(idOrKey)) ?? (await plans.list((p) => p.key === idOrKey))[0];
      return found ? { id: found.id, key: found.key } : undefined;
    },
    workflowExists(workflowId) {
      return (source.generations?.current.workflows ?? source.workflows).has(workflowId.split("::")[0]!);
    },
  };
}

/** How deep a parent chain is followed before it is treated as broken (and so denied). */
const MAX_DEPTH = 64;
/**
 * How many runs' facts are held. They are the index a restricted list read is filtered
 * through before any log is read (#367), so the bound is set well above a large store: past
 * it, the oldest entries go first, and a run that was evicted costs one `run.created` line to
 * learn again. A few hundred bytes each.
 */
const MAX_CACHED = 250_000;

export interface RunRoot {
  rootRunId: string;
  workflowId: string;
  /** The root's `run.created.actor` principal, when its log records one (#365). */
  startedBy?: string | undefined;
  /** The run whose readers alone may read this root (`RunFacts.audienceRunId`). */
  audienceRunId?: string | undefined;
}

/**
 * What a check is for: `read` shows a run (its snapshot, events, artifacts, gates, claims);
 * `act` changes or answers it. The default is `act`, so only a check that names itself a read can
 * reach a run through a borrowed audience.
 */
export type RunAccessKind = "read" | "act";

export class RunAccess {
  private readonly facts = new Map<string, RunFacts>();

  constructor(
    readonly resolver: ResourceResolver,
    readonly ownership: OwnershipStore,
  ) {}

  /** Seed the cache from a row the caller already holds (a `runs.list` page carries both facts). */
  learn(runId: string, facts: RunFacts): void {
    if (!this.facts.has(runId) && this.facts.size >= MAX_CACHED) {
      const oldest = this.facts.keys().next();
      if (!oldest.done) this.facts.delete(oldest.value);
    }
    this.facts.set(runId, facts);
  }

  private async factsOf(runId: string): Promise<RunFacts | undefined> {
    const cached = this.facts.get(runId);
    if (cached) return cached;
    let found: RunFacts | undefined;
    try {
      found = await this.resolver.run(runId);
    } catch {
      // A log that cannot be read is a run this check cannot vouch for: deny, never allow.
      return undefined;
    }
    // Absence is not cached: the run may be created a moment from now.
    if (found) this.learn(runId, found);
    return found;
  }

  /** The run's root and the root's workflow, or `undefined` when the chain is missing or broken. */
  async root(runId: string): Promise<RunRoot | undefined> {
    let id = runId;
    for (let depth = 0; depth < MAX_DEPTH; depth++) {
      const facts = await this.factsOf(id);
      if (!facts) return undefined;
      if (!facts.parentRunId)
        return {
          rootRunId: id,
          workflowId: facts.workflowId,
          ...(facts.startedBy !== undefined ? { startedBy: facts.startedBy } : {}),
          ...(facts.audienceRunId !== undefined ? { audienceRunId: facts.audienceRunId } : {}),
        };
      id = facts.parentRunId;
    }
    return undefined;
  }

  /**
   * Whether `principal` may see `runId`. For a principal whose runs are unrestricted (a plan
   * list does not narrow runs) this is true without
   * a lookup - including for an id that names nothing, whose not-found is then the model's.
   */
  async allows(principal: Principal, runId: string, access: RunAccessKind = "act"): Promise<boolean> {
    if (runsUnrestricted(principal.scope)) return true;
    const root = await this.judged(runId, access);
    if (!root) return false;
    return this.rootAllows(principal, root);
  }

  /**
   * The root a run's access is judged by: its own, or for a root that borrows its readers
   * (`audienceRunId`), to read it, that audience's root. One step only: an audience that borrows in
   * turn, or that cannot be read, grants nobody. To act on such a root, no restricted principal
   * qualifies.
   */
  private async judged(runId: string, access: RunAccessKind): Promise<RunRoot | undefined> {
    const root = await this.root(runId);
    if (!root?.audienceRunId) return root;
    if (access !== "read") return undefined;
    const audience = await this.root(root.audienceRunId);
    return audience && !audience.audienceRunId ? audience : undefined;
  }

  rootAllows(principal: Principal, root: RunRoot, owners?: (rootRunId: string) => string | undefined): boolean {
    if (!workflowAllowed(principal.scope, root.workflowId)) return false;
    if (principal.scope.runs === "all") return true;
    const owner = this.ownerOf(root, owners);
    return owner !== undefined && owner === principal.id;
  }

  /**
   * Whether `principal` may see every one of `runIds`, judged against one read of ownership
   * (#367). Roots come first, since what a run is never changes; then every root is judged
   * synchronously against the same `ownerView`, so the answer is one state of ownership.
   */
  async allowsAll(principal: Principal, runIds: Iterable<string>, access: RunAccessKind = "act"): Promise<boolean> {
    if (runsUnrestricted(principal.scope)) return true;
    const roots: RunRoot[] = [];
    for (const runId of runIds) {
      const root = await this.judged(runId, access);
      if (!root) return false;
      roots.push(root);
    }
    const owners = this.ownership.ownerView();
    return roots.every((root) => this.rootAllows(principal, root, owners));
  }

  /**
   * Who owns a root for visibility. The durable `ownership.json` record decides, as it always
   * has: it is written before execution starts, and `OwnershipStore.forget` can correct it,
   * which an immutable log line cannot. The root's `run.created.actor` (#365) is a second
   * witness: when it names a different principal, the root is owned by nobody rather than by
   * either. A log from before actors were recorded names nobody and changes nothing.
   */
  ownerOf(root: RunRoot, owners?: (rootRunId: string) => string | undefined): string | undefined {
    const recorded = owners ? owners(root.rootRunId) : this.ownership.owner(root.rootRunId);
    if (recorded === undefined) return undefined;
    return root.startedBy === undefined || root.startedBy === recorded ? recorded : undefined;
  }

  /** Whether the run is a dry run by its own `run.created`; a run this cannot read is not one. */
  async dryRun(runId: string): Promise<boolean> {
    return (await this.factsOf(runId))?.dryRun === true;
  }

  /** Whether `ancestor` is `runId` or one of its ancestors - "this run and its descendants". */
  async within(runId: string, ancestor: string): Promise<boolean> {
    let id: string | undefined = runId;
    for (let depth = 0; id && depth < MAX_DEPTH; depth++) {
      if (id === ancestor) return true;
      id = (await this.factsOf(id))?.parentRunId;
    }
    return false;
  }
}
