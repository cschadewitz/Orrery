/**
 * Consolidation, run (#1402, experimental flag `project-memory`; ADR 0012): the workflow that turns
 * an ended request's record into proposed notes, and what starts it.
 *
 * - `MemoryConsolidator` starts the configured workflow (the shipped `memory-consolidate`) when a
 *   request reaches a final state, and at daemon start for requests that ended while it was down
 *   or whose consolidation failed or was cancelled. Orrery has no time-based trigger, so nothing
 *   here assumes a schedule. A request is consolidated for the person its run works for, and not
 *   at all when it works for nobody. One consolidation runs at a time.
 * - `custom:memory-evidence` reads the request's record and the notes the consolidator may be
 *   shown into `vars.memoryRecord`, for the prompt. It shows shared, shareable notes only, never a
 *   person's own nor a private one. The deterministic reconcile still sees every note the person has.
 * - `custom:memory-consolidate` checks the consolidator's answer (`checkConsolidation`) against
 *   the same record, recomputed, and writes what survives in one durable journal event
 *   (`MemoryService.consolidate`). Dropped candidates' reasons stay in the run's own output; the
 *   daemon log gets only how many, since a reason can echo the model's text.
 *
 * Both nodes run only in a root run nobody started by hand (no actor, no origin): a client cannot
 * point them at another person's request. The request is read from the run's launch vars as
 * admitted, never from its working vars. Those vars also name the request's program run
 * (`runId`): the daemon shows a consolidation run, its vars, log and artifacts only to who may
 * read that run (its audience), since they carry the same record.
 *
 * Consolidation is opted into twice, like a brief: by the configuration the run was admitted
 * under and by the live one. Both are checked again under the journal's lock just before the
 * write, so turning it off, or moving memory's place, stops a write already waiting there.
 */
import {
  checkConsolidation,
  MEMORY_BRIEF_BUDGET_TOKENS,
  memorySessionPlace,
  OrreryError,
  type CustomNode,
  type OrreryConfig,
  type Logger,
  type MemoryAdmissionMethodName,
  MEMORY_PROMOTION_DEFAULTS,
  type MemoryPromotionSettings,
  type MemoryEntry,
  type MemoryEvidence,
  type MemorySessionPlace,
  type Request,
  type RunOverrides,
} from "@orrery/core";
import type { Stores } from "@orrery/store";
import {
  completed,
  failed,
  type NodeExecutor,
  type NodeExecutorRegistry,
  type StepContext,
  type StepOutcome,
} from "../executors/types.js";
import { requestEvidence, type RequestEvidence } from "./consolidation.js";
import { briefScope, type MemoryAdmissionResult, type MemoryPromotionResult, type MemoryService } from "./service.js";
import { memoryAdmittingGate } from "../lifecycle/completion-gates.js";
import type { LifecycleGateRunner } from "../lifecycle/gates.js";

/** The launch var naming the request a consolidation run consolidates. */
export const MEMORY_CONSOLIDATION_VAR = "consolidation";
/** The working var the evidence node publishes for the prompt. */
export const MEMORY_RECORD_VAR = "memoryRecord";
/** The deliverable kind the consolidator writes. */
export const MEMORY_CANDIDATES_KIND = "memory-candidates";
/** The workflow role the consolidator fills: `reviewer`, which every config running the shipped workflows already fills. */
export const MEMORY_CONSOLIDATOR_ROLE = "reviewer";

/** The configuration a run was admitted under, as far as memory goes; absent outside a generation. */
export type AdmittedMemory = { readonly memory?: OrreryConfig["memory"] | undefined } | undefined;

export interface MemoryConsolidationSettings {
  readonly workflow: string;
  readonly agent?: string | undefined;
  readonly model?: string | undefined;
  readonly evidenceChars: number;
  /**
   * The per-request spend cap in US dollars, all attempts together (the lower of both
   * configurations'); absent: none. See `consolidationSpend` for how the spend is counted.
   */
  readonly maxBudgetUsd?: number | undefined;
  /** How learned notes become active (#1403): `auto` only while both configurations choose it. */
  readonly admission: MemoryAdmissionMethodName;
  /** The promotion ladder's rules (#1404), the narrower of both configurations' (`narrowerPromotion`). */
  readonly promotion: MemoryPromotionSettings;
}

/**
 * The promotion rules both configurations allow: the kinds both name, the higher thresholds and
 * the longer fade. A configuration without them (an older admitted one) has the defaults.
 */
export function narrowerPromotion(
  live: MemoryPromotionSettings | undefined,
  admitted: MemoryPromotionSettings | undefined,
): MemoryPromotionSettings {
  const a = live ?? MEMORY_PROMOTION_DEFAULTS;
  const b = admitted ?? MEMORY_PROMOTION_DEFAULTS;
  return {
    pinKinds: a.pinKinds.filter((kind) => b.pinKinds.includes(kind)),
    pinConfirmations: Math.max(a.pinConfirmations, b.pinConfirmations),
    pinReads: Math.max(a.pinReads, b.pinReads),
    fadeDays: Math.max(a.fadeDays, b.fadeDays),
  };
}

/**
 * What the nodes and the consolidator read: absent settings mean consolidation is off. Given the
 * run's admitted configuration, both answer for that and the live one together (never wider than
 * either); without it, for the live one alone (before a run is admitted).
 */
export interface MemoryConsolidationSource {
  readonly memory: MemoryService;
  readonly place: (admitted?: AdmittedMemory) => MemorySessionPlace;
  readonly settings: (admitted?: AdmittedMemory) => MemoryConsolidationSettings | undefined;
  /**
   * The gates `memory.admitting` asks (#1941, experimental flag `hooks`): read at each admission, and
   * asked only when one is registered there. Absent or `undefined`, admission is as before.
   */
  readonly admissionGates?: (() => LifecycleGateRunner | undefined) | undefined;
}

/**
 * Consolidation's settings from the live `memory` configuration and, for a run, the one it was
 * admitted under: off unless both opt in; private notes shown only when both allow them; the
 * smaller record bound. The workflow, agent and model are the live ones (they pick what starts).
 */
export function consolidationSettings(
  live: OrreryConfig["memory"] | undefined,
  admitted?: AdmittedMemory,
): MemoryConsolidationSettings | undefined {
  const now = live?.consolidate;
  // Paused learning (#1403) stops consolidation and admission, and leaves memory on.
  if (!now?.enabled || live?.learningPaused === true) return undefined;
  const then = admitted ? admitted.memory?.consolidate : now;
  if (!then?.enabled) return undefined;
  const chosen: MemoryAdmissionMethodName = live?.admission ?? "ask";
  return {
    workflow: now.workflow,
    agent: now.agent,
    model: now.model,
    evidenceChars: Math.min(now.evidenceChars, then.evidenceChars),
    ...lowerBudget(now.maxBudgetUsd, then.maxBudgetUsd),
    // The narrower method: `ask` unless both choose the same other one (an older admitted
    // configuration, which had no choice, asks).
    admission: chosen === (admitted ? (admitted.memory?.admission ?? "ask") : chosen) ? chosen : "ask",
    promotion: narrowerPromotion(live?.promotion, admitted ? admitted.memory?.promotion : live?.promotion),
  };
}

/** The lower of two spend caps, either absent: a cap either configuration sets holds. */
function lowerBudget(a: number | undefined, b: number | undefined): { maxBudgetUsd?: number } {
  const cap = a === undefined ? b : b === undefined ? a : Math.min(a, b);
  return cap === undefined ? {} : { maxBudgetUsd: cap };
}

/** What a request's consolidations have spent so far (`consolidationSpend`). */
export interface ConsolidationSpend {
  /** US dollars: what the agents reported, and for a session that reported nothing, its whole cap. */
  readonly spentUsd: number;
  /** The consolidation runs started for the request. */
  readonly attempts: number;
  /** Agent sessions that took a turn and reported no spend, each counted at its whole cap. */
  readonly unreported: number;
}

type SpendEvents = Pick<Stores["events"], "listRuns" | "readRange" | "readTypes">;

/**
 * What the consolidations of request `requestId` have spent, from their record: every root run
 * Orrery started for it (no actor, no origin, its launch var naming the request), whatever
 * workflow it ran, so changing `memory.consolidate.workflow` does not forget earlier attempts; and
 * every run below one. Each agent session that took a turn
 * counts the most it reported (the last `usage_update` cost Claude Code sent, or the spend a cap
 * failure recorded): an estimate, and the call that crosses a cap is spent. A session that took
 * a turn and reported nothing counts as the whole cap its run was started with
 * (`consolidation.maxBudgetUsd`), or as `uncappedUsd` for a run started without one, so it is
 * never counted as free. A run that never got to an agent turn spent nothing. Sessions of the
 * steps in `held` are left out: those steps hold a reservation, which the caller counts instead.
 */
export async function consolidationSpend(
  events: SpendEvents,
  requestId: string,
  uncappedUsd: number,
  held: ReadonlySet<string> = new Set(),
): Promise<ConsolidationSpend> {
  const roots = new Map<string, number | undefined>();
  const children = new Map<string, string[]>();
  for (const runId of await events.listRuns()) {
    const [created] = await events.readRange(runId, { limit: 1 });
    if (created?.type !== "run.created") continue;
    const parent = created.payload.parentRunId;
    if (parent !== undefined) {
      children.set(parent, [...(children.get(parent) ?? []), runId]);
      continue;
    }
    if (created.payload.actor !== undefined || created.payload.origin !== undefined) continue;
    const launch = created.payload.vars?.[MEMORY_CONSOLIDATION_VAR] as
      { requestId?: unknown; maxBudgetUsd?: unknown } | undefined;
    if (launch?.requestId !== requestId) continue;
    const granted = launch.maxBudgetUsd;
    roots.set(runId, typeof granted === "number" && Number.isFinite(granted) && granted > 0 ? granted : undefined);
  }
  let spentUsd = 0,
    unreported = 0;
  for (const [root, granted] of roots) {
    const tree = [root];
    for (let i = 0; i < tree.length; i++) tree.push(...(children.get(tree[i]!) ?? []));
    for (const runId of new Set(tree)) {
      const sessions = new Map<string, number | undefined>();
      const stepSessions = new Map<string, Set<string>>();
      const read = await events.readTypes(runId, ["agent.turn.started", "agent.update", "step.failed"]);
      const raise = (sessionId: string, amount: unknown) => {
        if (typeof amount !== "number" || !Number.isFinite(amount) || amount < 0) return;
        const before = sessions.get(sessionId);
        sessions.set(sessionId, before === undefined ? amount : Math.max(before, amount));
      };
      for (const event of read) {
        if (event.type === "agent.turn.started") {
          if (held.has(event.payload.stepRunId)) continue;
          if (!sessions.has(event.payload.sessionId)) sessions.set(event.payload.sessionId, undefined);
          const of = stepSessions.get(event.payload.stepRunId) ?? new Set<string>();
          stepSessions.set(event.payload.stepRunId, of.add(event.payload.sessionId));
        } else if (event.type === "agent.update") {
          const cost = event.payload.update.cost;
          if (cost?.currency === "USD" && sessions.has(event.payload.sessionId))
            raise(event.payload.sessionId, cost.amount);
        } else if (event.type === "step.failed" && event.payload.error.code === "AGENT_CAP_REACHED") {
          for (const sessionId of stepSessions.get(event.payload.stepRunId) ?? [])
            raise(sessionId, event.payload.error.details?.costUsd);
        }
      }
      for (const amount of sessions.values()) {
        if (amount !== undefined) spentUsd += amount;
        else {
          unreported++;
          spentUsd += granted ?? uncappedUsd;
        }
      }
    }
  }
  return { spentUsd, attempts: roots.size, unreported };
}

/**
 * What request `requestId`'s consolidation may still spend under `settings`, in US dollars (never
 * below zero), or undefined when no cap is set: the cap less what the record says was spent and
 * less what running steps hold reserved (`reserved`: step run id -> dollars).
 */
export async function consolidationBudgetLeft(
  events: SpendEvents,
  settings: MemoryConsolidationSettings,
  requestId: string,
  reserved: ReadonlyMap<string, number> = new Map(),
): Promise<number | undefined> {
  const cap = settings.maxBudgetUsd;
  if (cap === undefined) return undefined;
  // One snapshot for both: a step released while the record is read stays counted, once, by its
  // reservation, and its sessions stay out of the record's sum.
  const holding = new Map(reserved);
  const { spentUsd } = await consolidationSpend(events, requestId, cap, new Set(holding.keys()));
  let held = 0;
  for (const amount of holding.values()) held += amount;
  return Math.max(0, cap - spentUsd - held);
}

/** Where consolidation reads and writes: the repo only while the admitted and live ones agree. */
export function consolidationPlace(
  workspace: string,
  live: OrreryConfig["memory"] | undefined,
  admitted?: AdmittedMemory,
): MemorySessionPlace {
  return admitted
    ? briefScope(workspace, admitted, live, MEMORY_BRIEF_BUDGET_TOKENS).place
    : memorySessionPlace(workspace, live?.repo);
}

const samePlace = (a: MemorySessionPlace, b: MemorySessionPlace) => a.workspace === b.workspace && a.repo === b.repo;

const TERMINAL: ReadonlySet<Request["status"]> = new Set(["completed", "failed", "cancelled"]);

/** The request a consolidation run was launched for, when the run may consolidate at all. */
async function launched(ctx: StepContext, source: MemoryConsolidationSource | undefined, admitted: AdmittedMemory) {
  if (!source?.settings(admitted)) throw new OrreryError("NOT_SUPPORTED", "memory consolidation is off");
  const [created] = await ctx.stores.events.readTypes(ctx.run.id, ["run.created"]);
  if (
    !created ||
    created.type !== "run.created" ||
    created.payload.parentRunId !== undefined ||
    created.payload.actor !== undefined ||
    created.payload.origin !== undefined
  )
    throw new OrreryError("NOT_SUPPORTED", "only Orrery starts a memory consolidation");
  // As launched: the private record's copy when there is one, else the run's creation event.
  // Never the working vars, which a step may change.
  const launch = (ctx.run.launchVar(MEMORY_CONSOLIDATION_VAR) ?? created.payload.vars[MEMORY_CONSOLIDATION_VAR]) as
    { requestId?: unknown; runId?: unknown } | undefined;
  const requestId = typeof launch?.requestId === "string" ? launch.requestId : undefined;
  const request = requestId ? await ctx.stores.requests.get(requestId) : undefined;
  if (!request?.programRunId || !TERMINAL.has(request.status))
    throw new OrreryError("RUN_STATE", "a consolidation needs a request that has ended", { requestId });
  // The run is shown to the audience its vars name; it must be the request's own program run.
  if (launch?.runId !== request.programRunId)
    throw new OrreryError("RUN_STATE", "a consolidation must name the request's program run", { requestId });
  return { request, programRunId: request.programRunId };
}

async function record(ctx: StepContext, maybe: MemoryConsolidationSource | undefined) {
  // An eval trial (#2465) reads no project memory and adds none, whatever workflow it tests.
  if (ctx.run.state.run.evalTrial)
    throw new OrreryError("NOT_SUPPORTED", "an eval trial does not read or write project memory");
  const admitted = ctx.admittedMemory?.();
  const { request, programRunId } = await launched(ctx, maybe, admitted);
  const source = maybe!;
  const settings = source.settings(admitted)!;
  const place = source.place(admitted);
  const reader = await source.memory.consolidationReader(programRunId, place);
  if (!reader) throw new OrreryError("RUN_STATE", "the request works for nobody; it is consolidated for no one");
  const evidence = await requestEvidence(ctx.stores, request.id, {
    requestBy: reader.person,
    maxChars: settings.evidenceChars,
  });
  if (!evidence) throw new OrreryError("RUN_STATE", "the request has no record");
  return { request, programRunId, reader, evidence, settings, place, admitted };
}

const refused = (error: unknown): StepOutcome =>
  failed(
    error instanceof OrreryError ? error.code : "INTERNAL",
    error instanceof Error ? error.message : String(error),
    {},
    false,
    "none",
  );

/**
 * The notes a consolidator is shown: shared and shareable ones only. Never a person's own, and never
 * a private shared note, even where a brief may carry one: what it is shown is kept in the run's
 * record, which its request's readers may read without any memory access. The deterministic
 * reconcile still sees every note the person has.
 */
export function shownNotes(entries: readonly MemoryEntry[]): MemoryEntry[] {
  return entries.filter(
    (entry) =>
      entry.owner.kind === "shared" &&
      (entry.status === "active" || entry.status === "stale") &&
      entry.visibility === "shareable",
  );
}

/** The record as the prompt shows it: one block per item, its id and kind to cite it by. */
export function renderEvidence(items: readonly MemoryEvidence[]): string {
  return items
    .map((item) => {
      const head = `### ${item.id} · ${item.kind} · ${item.origin === "person" ? "a person's words" : `${item.origin}'s words`} · ${item.at}`;
      const context = item.context ? `\n(${item.context.replace(/\n/g, "; ")})` : "";
      return `${head}${context}\n${item.text ? item.text : "(no words of its own)"}`;
    })
    .join("\n\n");
}

export function renderNotes(entries: readonly MemoryEntry[]): string {
  if (!entries.length) return "(none)";
  return entries
    .map(
      (entry) =>
        `- ${entry.id} [${entry.kind}${entry.topic ? ` · ${entry.topic}` : ""} · ${entry.status} · ${entry.trust}] ${entry.text.replace(/\n/g, " ")}`,
    )
    .join("\n");
}

export interface MemoryEvidenceNode extends CustomNode {
  type: "custom:memory-evidence";
}
export interface MemoryConsolidateNode extends CustomNode {
  type: "custom:memory-consolidate";
}

/** `custom:memory-evidence`: publish the record and the notes for the consolidator's prompt. */
export function memoryEvidenceExecutor(
  source: MemoryConsolidationSource | undefined,
): NodeExecutor<MemoryEvidenceNode> {
  return {
    type: "custom:memory-evidence",
    async execute(ctx) {
      try {
        const { request, reader, evidence } = await record(ctx, source);
        const shown = shownNotes(reader.entries);
        await ctx.emit({
          type: "vars.set",
          payload: {
            vars: {
              [MEMORY_RECORD_VAR]: {
                requestId: request.id,
                key: evidence.evidence.key,
                evidence: renderEvidence(evidence.evidence.items),
                omitted: evidence.evidence.omitted,
                notes: renderNotes(shown),
              },
            },
          },
        });
        return completed({
          data: { items: evidence.evidence.items.length, omitted: evidence.evidence.omitted, notes: shown.length },
        });
      } catch (error) {
        return refused(error);
      }
    },
  };
}

/** `custom:memory-consolidate`: check the consolidator's answer and write what survives. */
export function memoryConsolidateExecutor(
  source: MemoryConsolidationSource | undefined,
  logger?: Logger,
): NodeExecutor<MemoryConsolidateNode> {
  return {
    type: "custom:memory-consolidate",
    async execute(ctx) {
      let checked: Awaited<ReturnType<typeof record>>;
      try {
        checked = await record(ctx, source);
      } catch (error) {
        return refused(error);
      }
      const { programRunId, reader, evidence, place, admitted, settings } = checked;
      const vars = (await ctx.evalContext()).vars as Record<string, unknown> | undefined;
      const shownKey = (vars?.[MEMORY_RECORD_VAR] as { key?: unknown } | undefined)?.key;
      if (shownKey !== evidence.evidence.key)
        return failed(
          "RUN_STATE",
          "the request's record changed after the consolidator was shown it",
          {},
          false,
          "none",
        );
      const [answer] = await ctx.resolveInputs([{ kind: MEMORY_CANDIDATES_KIND, required: true }]);
      if (answer!.producedBy.runId !== ctx.run.id)
        return failed("ARTIFACT_INVALID", "the candidates were not written by this consolidation", {}, false, "none");
      // The answer is untrusted output: the run's secrets are redacted before anything is kept.
      const candidates = ctx.run.redactSecrets((answer!.data as { candidates?: unknown }).candidates);
      const check = checkConsolidation(candidates, evidence.evidence.items, reader.entries, {
        writable: reader.writable,
      });
      // Only how many, never why: a reason can carry the model's text, and the daemon log is read
      // by operators outside the record's audience. The reasons are in this run's own output.
      if (check.dropped.length)
        (logger ?? ctx.logger).warn("memory consolidation dropped candidates", {
          runId: ctx.run.id,
          requestId: evidence.request.id,
          dropped: check.dropped.length,
        });
      try {
        // Under the journal's lock, just before each write: still wanted, by the admitted and the
        // live configuration both (learning not paused), and still for the same place.
        const guard = () => {
          if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "the consolidation was cancelled");
          if (!source!.settings(admitted))
            throw new OrreryError("NOT_SUPPORTED", "memory consolidation was turned off before the write");
          if (!samePlace(source!.place(admitted), place))
            throw new OrreryError("RUN_STATE", "memory's place changed before the write");
        };
        const written = await source!.memory.consolidate(programRunId, place, check, {
          agentId: answer!.producedBy.agentId ?? MEMORY_CONSOLIDATOR_ROLE,
          consolidationRunId: ctx.run.id,
          key: evidence.evidence.key,
          guard,
        });
        // Admission (#1403): what the owner's method admits becomes active now; the rest waits for
        // a person. The method is the one the run began with, and still the same at each
        // activation. Admission never throws for a stop partway (learning paused, the method
        // changed): its result says what is active, what waits, and what could not be read back.
        const method = settings.admission;
        const admitGuard = () => {
          guard();
          if (source!.settings(admitted)?.admission !== method)
            throw new OrreryError("NOT_SUPPORTED", "memory admission changed before the write");
        };
        // The `memory.admitting` gate (#1941): it can only hold a note the method would admit.
        const gates = source!.admissionGates?.();
        const gate = gates?.has("memory.admitting")
          ? memoryAdmittingGate(gates, { runId: ctx.run.id, now: () => ctx.clock.isoNow(), signal: ctx.signal })
          : undefined;
        const admission: MemoryAdmissionResult = written.proposed.length
          ? await source!.memory.admit(
              written.proposed,
              {
                place,
                evidence: evidence.evidence.items,
                owner: { person: reader.person, principal: reader.principal },
              },
              { consolidationRunId: ctx.run.id, guard: admitGuard, method, ...(gate ? { gate } : {}) },
            )
          : { admitted: [], waiting: [] };
        // Promotion (#1404): the ladder's rules after every consolidation, so the core is within
        // its budget once this run ends. Like admission it never throws for a stop partway.
        const promotion: MemoryPromotionResult = await source!.memory.promote(reader.person, settings.promotion, {
          consolidationRunId: ctx.run.id,
          guard,
        });
        return completed({ data: { ...written, dropped: [...check.dropped], admission, promotion } });
      } catch (error) {
        return refused(error);
      }
    },
  };
}

/** Bind the consolidation nodes in `registry` to `source`; unbound, they refuse to run. */
export function bindMemoryConsolidation(
  registry: NodeExecutorRegistry,
  source: MemoryConsolidationSource,
  logger?: Logger,
): void {
  registry.register(memoryEvidenceExecutor(source)).register(memoryConsolidateExecutor(source, logger));
}

/** How the consolidator starts a run and drives it to its end (the daemon's admission path). */
export type MemoryConsolidationLaunch = (input: {
  workflowId: string;
  vars: Record<string, unknown>;
  overrides?: RunOverrides;
}) => Promise<{ runId: string; status: string }>;

export interface MemoryConsolidatorOptions extends MemoryConsolidationSource {
  readonly stores: Pick<Stores, "requests" | "events">;
  readonly launch: MemoryConsolidationLaunch;
  readonly logger: Logger;
  /** At most this many requests are caught up at one start. Default 5. */
  readonly catchUpLimit?: number;
  /** Only requests that ended this recently are caught up, in ms. Default 14 days. */
  readonly catchUpWindowMs?: number;
  readonly now?: () => number;
}

/**
 * Starts consolidation runs, one at a time: for each request that reaches a final state, and at
 * daemon start for recent ended requests whose record has no consolidation yet.
 */
export class MemoryConsolidator {
  private readonly queued = new Set<string>();
  private chain: Promise<void> = Promise.resolve();
  private closed = false;

  constructor(private readonly options: MemoryConsolidatorOptions) {}

  /** What the workflow's nodes read, for `bindMemoryConsolidation`. */
  get source(): MemoryConsolidationSource {
    return this.options;
  }

  /** A request reached a state: consolidate it if it ended. */
  settled(request: Request): void {
    if (TERMINAL.has(request.status)) this.enqueue(request.id);
  }

  /**
   * At start: requests that ended while Orrery was down, or whose consolidation did not finish. At
   * most `catchUpLimit` start, fairly across starts: requests never tried come first (newest
   * first), then those tried longest ago, so requests that keep failing cannot keep an older one
   * from its turn. The ones left for a later start are reported, by count.
   */
  async catchUp(): Promise<void> {
    const settings = this.options.settings();
    if (!settings) return;
    const now = (this.options.now ?? Date.now)();
    const window = this.options.catchUpWindowMs ?? 14 * 24 * 3600_000;
    const limit = this.options.catchUpLimit ?? 5;
    const tried = await this.lastAttempts();
    const newest = (a: Request, b: Request) => (a.updatedAt < b.updatedAt ? 1 : a.updatedAt > b.updatedAt ? -1 : 0);
    const ended = (await this.options.stores.requests.list((request) => TERMINAL.has(request.status)))
      .filter((request) => request.programRunId && now - Date.parse(request.updatedAt) <= window)
      .sort((a, b) => {
        const at = tried.get(a.id),
          bt = tried.get(b.id);
        if (at === undefined || bt === undefined) return at === bt ? newest(a, b) : at === undefined ? -1 : 1;
        return at < bt ? -1 : at > bt ? 1 : newest(a, b);
      });
    let started = 0,
      deferred = 0;
    for (const request of ended) {
      if (await this.done(request, settings)) continue;
      if (started < limit) {
        this.enqueue(request.id);
        started++;
      } else deferred++;
    }
    if (deferred)
      this.options.logger.warn("memory consolidation deferred requests to a later start", { started, deferred });
  }

  /** When each request's consolidation was last started, from the consolidation runs Orrery started. */
  private async lastAttempts(): Promise<Map<string, string>> {
    const tried = new Map<string, string>();
    for (const runId of await this.options.stores.events.listRuns()) {
      const [created] = await this.options.stores.events.readRange(runId, { limit: 1 });
      // Any workflow: an attempt under a workflow configured earlier is still an attempt.
      if (created?.type !== "run.created") continue;
      if (
        created.payload.parentRunId !== undefined ||
        created.payload.actor !== undefined ||
        created.payload.origin !== undefined
      )
        continue;
      const launch = created.payload.vars?.[MEMORY_CONSOLIDATION_VAR] as { requestId?: unknown } | undefined;
      if (typeof launch?.requestId !== "string") continue;
      const before = tried.get(launch.requestId);
      if (before === undefined || created.at > before) tried.set(launch.requestId, created.at);
    }
    return tried;
  }

  /** Wait for every queued consolidation to finish. */
  idle(): Promise<void> {
    return this.chain;
  }

  close(): void {
    this.closed = true;
  }

  /**
   * What the consolidation run `runId` may still spend (#1402), for the orchestrator's
   * `consolidationBudget`: the request's per-request cap less what its consolidations have spent,
   * this run's earlier sessions included, reserved for the step. Undefined when no cap is
   * configured; refused when consolidation is off or learning is paused, so a step admitted
   * before that never runs uncapped.
   */
  readonly budget = async (consolidation: {
    runId: string;
    stepRunId: string;
    launch: unknown;
    admitted: AdmittedMemory;
  }): Promise<{ maxBudgetUsd: number; release: () => void } | undefined> => {
    const settings = this.options.settings(consolidation.admitted);
    const requestId = (consolidation.launch as { requestId?: unknown } | undefined)?.requestId;
    // A consolidation that may no longer run (turned off, learning paused, or a launch that names
    // no request) gets no agent at all: never one without its cap.
    if (!settings)
      throw new OrreryError(
        "NOT_SUPPORTED",
        "memory consolidation is off or learning is paused, so this consolidation starts no agent",
        { reason: "consolidation-off" },
      );
    if (typeof requestId !== "string")
      throw new OrreryError("RUN_STATE", "this consolidation names no request, so it starts no agent");
    // No cap configured: the step runs as any other.
    // One reservation at a time per request: what is left is computed and taken under the lock,
    // so two steps never both get the same allowance.
    return this.locked(requestId, async () => {
      const held = this.reservations(requestId);
      const left = await consolidationBudgetLeft(this.options.stores.events, settings, requestId, held);
      if (left === undefined) return undefined;
      held.set(consolidation.stepRunId, left);
      let released = false;
      return {
        maxBudgetUsd: left,
        release: () => {
          if (released) return;
          released = true;
          held.delete(consolidation.stepRunId);
        },
      };
    });
  };

  /** Running steps' reservations, by request: step run id -> dollars. */
  private readonly reserved = new Map<string, Map<string, number>>();
  private readonly locks = new Map<string, Promise<unknown>>();

  private reservations(requestId: string): Map<string, number> {
    let held = this.reserved.get(requestId);
    if (!held) this.reserved.set(requestId, (held = new Map()));
    return held;
  }

  private locked<T>(requestId: string, work: () => Promise<T>): Promise<T> {
    const before = this.locks.get(requestId) ?? Promise.resolve();
    const next = before.then(work, work);
    const tail = next.catch(() => undefined);
    this.locks.set(requestId, tail);
    void tail.then(() => {
      if (this.locks.get(requestId) === tail) this.locks.delete(requestId);
    });
    return next;
  }

  /**
   * Whether the request needs no consolidation: its current record already has one in the
   * journal, it works for nobody, or it has spent its budget.
   */
  private async done(request: Request, settings: MemoryConsolidationSettings): Promise<boolean> {
    const reader = await this.options.memory.consolidationReader(request.programRunId!, this.options.place());
    if (!reader) return true; // nobody's request: nothing to do, ever
    const evidence = await requestEvidence(this.options.stores, request.id, { requestBy: reader.person });
    if (!evidence || (await this.options.memory.consolidated(evidence.evidence.key))) return true;
    const left = await consolidationBudgetLeft(
      this.options.stores.events,
      settings,
      request.id,
      this.reservations(request.id),
    );
    if (left !== 0) return false;
    this.options.logger.info("memory consolidation of this request spent its budget; it is not tried again", {
      requestId: request.id,
    });
    return true;
  }

  private enqueue(requestId: string): void {
    if (this.closed || this.queued.has(requestId)) return;
    this.queued.add(requestId);
    this.chain = this.chain.then(async () => {
      try {
        await this.consolidate(requestId);
      } catch (error) {
        this.options.logger.warn("memory consolidation did not finish; it is tried again at the next start", {
          requestId,
          error: error instanceof Error ? error.message : String(error),
        });
      } finally {
        this.queued.delete(requestId);
      }
    });
  }

  private async consolidate(requestId: string): Promise<void> {
    const settings = this.options.settings();
    if (this.closed || !settings) return;
    const request = await this.options.stores.requests.get(requestId);
    if (!request || !TERMINAL.has(request.status) || (await this.done(request, settings))) return;
    // The per-request spend cap: this attempt may spend what earlier ones left. Recorded with the
    // run, so a session of it that reports no spend counts as all of it.
    const left = await consolidationBudgetLeft(
      this.options.stores.events,
      settings,
      requestId,
      this.reservations(requestId),
    );
    const overrides: RunOverrides = {
      ...(settings.agent ? { roles: { [MEMORY_CONSOLIDATOR_ROLE]: settings.agent } } : {}),
      ...(settings.model ? { model: settings.agent ? { [settings.agent]: settings.model } : settings.model } : {}),
    };
    const { runId, status } = await this.options.launch({
      workflowId: settings.workflow,
      // `runId` names the audience the daemon shows this run to: whoever may read the request's run.
      vars: {
        [MEMORY_CONSOLIDATION_VAR]: {
          requestId,
          runId: request.programRunId,
          ...(left !== undefined ? { maxBudgetUsd: left } : {}),
        },
      },
      ...(Object.keys(overrides).length ? { overrides } : {}),
    });
    if (status !== "completed")
      this.options.logger.warn("memory consolidation did not finish; it is tried again at the next start", {
        requestId,
        runId,
        status,
      });
  }
}

export type { RequestEvidence };
