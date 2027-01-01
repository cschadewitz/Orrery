/**
 * MemoryService (#1395, experimental flag `project-memory`; ADR 0012): the only writer of project
 * memory, as `PlanService` is of the plan, and the one place that decides whose run this is.
 *
 * **Who a run works for.** The person comes from the verified `actor` (principal and the
 * credential that authenticated it) in the root run's sealed `run.created`, the execution record's
 * copy, found by following `parentRunId` from any child, and is mapped by `MemoryPeople`
 * (configuration the daemon supplies). Never from the public log, workflow vars, params or any
 * field a caller writes: nothing here takes a person from its input. Today a run is one of:
 * - started by a verified principal (a daemon client): its sealed root carries `actor`;
 * - started in process by the CLI (`orrery run`): its root has no actor;
 * - delegated from another daemon (#883): its root carries `origin`, and its actor is the parent
 *   daemon's enrolment principal, which is not a person here (delegation across daemons is #1410).
 * Orrery has no schedule or trigger that starts runs on its own yet, so "a run nobody started by
 * hand" is today exactly a root with no actor or with an origin. Both work for nobody and read
 * shared entries only, and so does a root whose principal maps to no person.
 *
 * **Who may write what.** A write is made by a verified actor (`MutationActor`, with the
 * credential that authenticated it). An actor that maps to a person makes explicit entries that are active at once with trust `stated`, and
 * may supersede, pin, unpin and forget entries that are shared or their own. Any other principal
 * may only propose a shared entry. The journal records the principal on every event
 * (`origin.actor`).
 *
 * **Where an entry is kept.** A user's entry placed everywhere lives in that user's user-memory
 * home (store/user-memory-home.ts), opened on first use and only when one is configured; every
 * other entry lives in the workspace store's journal, under the workspace identity. A
 * supersede stays in the journal of the entry it replaces. A `repo` place must be this
 * workspace's repository as its configuration names it (`repo`), never a caller's string.
 *
 * **Secrets.** The journal redacts the secrets a write passes from its text, why, quotes and
 * reasons. The rest of what is stored (topic, place, owner, the actor) is metadata the journal
 * does not scan, so a write whose metadata holds one of those secrets is refused here.
 *
 * **Forget** appends a tombstone and then purges the entry's content. If the purge fails, the
 * same forget, asked again, finishes it without a second tombstone.
 *
 * **One writer.** One service per journal in a process: a second is refused until the first is
 * closed. Across processes the journal's own sequence check keeps every append consistent.
 *
 * With the flag off nothing constructs this (`createMemoryService` returns `undefined`).
 */
import {
  composeBrief,
  MEMORY_ADMISSION_METHODS,
  MEMORY_PROMOTION_POLICY,
  memoryConfirmations,
  NO_MEMORY_COUNTS,
  planPromotion,
  type MemoryCounts,
  type MemoryPinSuggestion,
  type MemoryPromotionMove,
  type MemoryPromotionSettings,
  type ConsolidationCheck,
  featureEnabled,
  memoryEntries,
  memoryMoves,
  MemoryKindSchema,
  MemoryPlaceSchema,
  MemoryTopicSchema,
  MemoryVisibilitySchema,
  newId,
  repoIdentity,
  OrreryError,
  searchMemory,
  selectMemory,
  systemClock,
  type Clock,
  type BriefOptions,
  type MemoryAdmissionContext,
  type MemoryAdmissionMethodName,
  type MemoryBrief,
  type MemoryEntry,
  type MemoryEvent,
  type MemoryEventInput,
  type MemoryKind,
  type MemoryLevel,
  type MemoryMove,
  type MemoryOwner,
  type MemoryPlace,
  type MemorySearchOptions,
  type MemorySearchResult,
  type MemorySessionPlace,
  type MemoryHold,
  type MemoryState,
  type MemoryVisibility,
  type MutationActor,
  type OrreryEvent,
  type ScopedMemory,
} from "@orrery/core";
import {
  executionEvents,
  type ExecutionStore,
  type MemoryAppendOptions,
  type MemoryJournal,
  type MemoryPinDecline,
  type MemoryUsageLog,
  type UserMemoryHome,
} from "@orrery/store";

/** A configuration's `memory` settings, as far as the brief reads them. */
export interface MemoryBriefConfig {
  readonly repo?: string | undefined;
  readonly privateEntries?: boolean | undefined;
  readonly briefTokens?: number | undefined;
  /** Whether steps may call `memory_search` (#1398). */
  readonly search?: boolean | undefined;
  /** Whether steps may call `memory_mark` and `memory_propose` (#1401). */
  readonly marks?: boolean | undefined;
}

/** Composes the project memory brief for one agent step (#1396). */
export type MemoryBriefSource = (step: {
  runId: string;
  stepRunId: string;
  nodeId: string;
  /**
   * The `memory` settings of the configuration generation the run was admitted under, when it
   * was admitted under one (`{}` when that generation set none). Absent: the run has none.
   */
  run?: { memory?: MemoryBriefConfig | undefined } | undefined;
}) => Promise<MemoryBrief | undefined>;

/**
 * What a step's brief may cover, from the run's admitted settings and the live ones: never wider
 * than either. A repo only when both name the same repository; private entries only when both
 * allow them; the smaller budget; `memory_search` (#1398), and marks and proposals (#1401), only when both opt in. A run with no
 * admitted settings gets no repo, no private entries and no search, so a configuration changed after admission narrows a brief and never widens it.
 */
export function briefScope(
  workspace: string,
  run: { memory?: MemoryBriefConfig | undefined } | undefined,
  live: MemoryBriefConfig | undefined,
  defaultBudget: number,
): { place: MemorySessionPlace; allowPrivate: boolean; budgetTokens: number; search: boolean; marks: boolean } {
  const admitted = run?.memory;
  const runRepo = repoIdentity(admitted?.repo);
  const liveRepo = repoIdentity(live?.repo);
  const repo = runRepo !== undefined && runRepo === liveRepo ? runRepo : undefined;
  return {
    place: repo === undefined ? { workspace } : { workspace, repo },
    allowPrivate: admitted?.privateEntries === true && live?.privateEntries === true,
    budgetTokens: Math.min(admitted?.briefTokens ?? defaultBudget, live?.briefTokens ?? defaultBudget),
    search: admitted?.search === true && live?.search === true,
    marks: admitted?.marks === true && live?.marks === true,
  };
}

/**
 * Maps a verified actor to the person it works for. Configuration, so per-person memory is
 * additive. The daemon's mapping decides from the exact credential that authenticated the actor
 * (packages/daemon/src/memory-people.ts).
 */
export interface MemoryPeople {
  /** The person `actor` acts for, or `undefined`: it then reads and writes shared entries only. */
  personFor(actor: MutationActor): string | undefined;
}

/**
 * Every actor whose principal is in `principals` is `owner`; every other is nobody. For tests and
 * for an embedder whose actors are trusted as given; the daemon uses its credential-checked mapping.
 */
export function daemonOwnerPeople(owner: string, principals: Iterable<string>): MemoryPeople {
  const set = new Set(principals);
  return { personFor: (actor) => (set.has(actor.principalId) ? owner : undefined) };
}

/** What admission did (#1403): what became active, what waits and why, and whether it stopped. */
export interface MemoryAdmissionResult {
  /** Notes the journal holds as made active by this call. */
  admitted: string[];
  waiting: { entryId: string; reason: string }[];
  /** Notes whose activation was attempted but whose outcome could not be read back. */
  uncertain?: string[];
  /** Why it stopped before the end, when it did. */
  stopped?: string;
  /**
   * Notes the method would have admitted that a `memory.admitting` gate held (#1941, incubating
   * flag `hooks`): each is also in `waiting`. By gate id and fixed codes only.
   */
  held?: MemoryAdmissionHeld[];
}

/** A note a `memory.admitting` gate held, by gate id and fixed codes only (#1941). */
export interface MemoryAdmissionHeld {
  entryId: string;
  gate: string;
  failed: boolean;
  failure?: string;
}

/** What a `memory.admitting` gate said of one note (#1941): `hold` keeps it waiting for a person. */
export type MemoryAdmittingVerdict =
  | { readonly hold: false }
  | { readonly hold: true; readonly gate: string; readonly failed: boolean; readonly failure?: string };

/**
 * The `memory.admitting` gate (#1941, `lifecycle/completion-gates.ts`), asked for each note the
 * admission method would admit, just before it is made active. It can only hold a note.
 */
export type MemoryAdmittingGate = (entry: MemoryEntry) => Promise<MemoryAdmittingVerdict>;

/** What the promotion pass did (#1404): the moves the journal holds, the pins left to a person, and whether it stopped. */
export interface MemoryPromotionResult {
  /** Moves the journal holds as made by this pass, each with its reason and counts. */
  moved: MemoryPromotionMove[];
  /** Notes that qualify for the core but are a person's to pin. */
  suggestions: MemoryPinSuggestion[];
  /** Moves attempted whose outcome could not be read back. */
  uncertain?: string[];
  /** Why it stopped before the end, when it did. */
  stopped?: string;
}

/**
 * What a digest says when it cannot tell which notes to suggest pinning (#1404 part 2). One
 * stable sentence: the error behind it can name daemon-local paths, so it never leaves the daemon.
 */
export const MEMORY_SUGGESTIONS_UNKNOWN = "the memory read counters could not be read";

/** A note offered to a person to pin (#1404 part 2), with why and the counts behind it. */
export interface MemoryPinSuggestionView {
  readonly entry: MemoryEntry;
  readonly reason: string;
  readonly counts: MemoryCounts;
}

/**
 * One of the promotion's two passes (#1404): whose view it reads, the notes it measures, and the
 * notes it may move. The shared notes alone first, then a person's own over the shared ones held
 * fixed, so a private note never decides a shared change.
 */
interface PromotionPass {
  readonly reader: string | undefined;
  readonly sees: (entry: MemoryEntry) => boolean;
  readonly movable: (entry: MemoryEntry) => boolean;
}

function promotionPasses(person: string): PromotionPass[] {
  const own = (entry: MemoryEntry) => entry.owner.kind === "user" && entry.owner.principal === person;
  return [
    { reader: undefined, sees: (entry) => entry.owner.kind === "shared", movable: () => true },
    { reader: person, sees: (entry) => entry.owner.kind === "shared" || own(entry), movable: own },
  ];
}

/** A pin's or unpin's options: its reason, redacted with `secrets` like an entry's text. */
export interface MemoryLevelOptions extends MemoryAppendOptions {
  reason?: string;
}

/** What a caller says about a new entry. Never who it belongs to beyond "mine" or "shared": the service decides who "mine" is. */
export interface MemoryWrite {
  kind: MemoryKind;
  text: string;
  why?: string;
  topic?: string;
  /** `user`: the writer's own entry (needs a person). Default `shared`. */
  owner?: "shared" | "user";
  place: MemoryPlace;
  visibility?: MemoryVisibility;
}

export interface MemoryServiceOptions {
  journal: MemoryJournal;
  /** Where runs' `run.created` events are read from, to resolve their person. */
  events: { readTypes(runId: string, types: readonly OrreryEvent["type"][]): Promise<OrreryEvent[]> };
  /** The private execution record, whose sealed `run.created` holds the verified actor. */
  execution: ExecutionStore;
  /** The workspace identity: the workspace journal's id and every `project` place here. */
  workspace: string;
  /**
   * This workspace's repository identity now (`repoIdentity` of the remote its configuration
   * names), the only repo an entry written here may be placed in. Absent or `undefined`: no repo
   * entries are written.
   */
  repo?: (() => string | undefined) | undefined;
  people: MemoryPeople;
  /**
   * Opens the daemon owner's user-memory home, bound to the person it is for. Absent: no home
   * is kept here, and a user entry placed everywhere is refused.
   */
  home?: () => Promise<UserMemoryHome>;
  clock?: Clock;
}

/** How far up `parentRunId` a person is looked for; deeper than any real nesting. */
const MAX_RUN_DEPTH = 64;

const claimed = new WeakSet<MemoryJournal>();

const refuse = (reason: string, message: string, details: Record<string, unknown> = {}): never => {
  throw new OrreryError("MEMORY_INVALID", message, { reason, ...details });
};

/**
 * One change the service made: when, and the owners of the entries it touched. In-process only:
 * the owners decide who hears of it and never leave the daemon (#1397).
 */
/** The period a digest covers by default: a week (#1403). */
export const MEMORY_DIGEST_PERIOD_MS = 7 * 24 * 3600_000;

/** What was learned in a period (`MemoryService.digest`). */
export interface MemoryDigest {
  readonly since: string;
  readonly until: string;
  /** Notes the admission policy made active then, newest last; `entry` is absent once forgotten. */
  readonly admitted: readonly { entryId: string; at: string; entry?: MemoryEntry; undoable: boolean }[];
  /** Proposals still waiting for a person. */
  readonly waiting: readonly MemoryEntry[];
  /**
   * Which of `waiting` a `memory.admitting` gate held (#1941, experimental flag `hooks`), by the
   * gate's id and fixed codes only. Absent when none was.
   */
  readonly held?: readonly ({ entryId: string } & MemoryHold)[];
}

export interface MemoryChange {
  at: string;
  owners: MemoryOwner[];
}

/** Constructs the service only with project memory on and a store that keeps a memory journal. */
export function createMemoryService(
  options: Omit<MemoryServiceOptions, "journal"> & { journal: MemoryJournal | undefined },
): MemoryService | undefined {
  if (!featureEnabled("project-memory") || !options.journal) return undefined;
  return new MemoryService({ ...options, journal: options.journal });
}

/** A note's waiting reason for a `memory.admitting` hold (#1941): the gate's id and fixed code only. */
function heldReason(hold: Pick<MemoryHold, "gate" | "failure">): string {
  return hold.failure !== undefined
    ? `memory.admitting gate ${hold.gate} failed (${hold.failure}), which counts as a hold; a person decides`
    : `held by memory.admitting gate ${hold.gate}; a person decides`;
}

function heldBy(entryId: string, hold: Pick<MemoryHold, "gate" | "failed" | "failure">): MemoryAdmissionHeld {
  return {
    entryId,
    gate: hold.gate,
    failed: hold.failed,
    ...(hold.failure === undefined ? {} : { failure: hold.failure }),
  };
}

/** A `memory.admitting` hold the journal did not take (#1941): admission stops there. */
class HoldNotRecorded extends Error {
  constructor(entryId: string, gate: string) {
    super(`the hold of ${entryId} by memory.admitting gate ${gate} could not be recorded; admission stopped`);
  }
}

export class MemoryService {
  private readonly journal: MemoryJournal;
  private readonly clock: Clock;
  private home: Promise<UserMemoryHome> | undefined;
  private closed = false;
  private readonly listeners = new Set<(change: MemoryChange) => void>();

  constructor(private readonly options: MemoryServiceOptions) {
    if (claimed.has(options.journal))
      refuse("second-writer", "project memory already has a writer in this process; close it first");
    claimed.add(options.journal);
    this.journal = options.journal;
    this.clock = options.clock ?? systemClock;
  }

  /** Give up the writer's claim on the journal. */
  close(): void {
    if (this.closed) return;
    this.closed = true;
    claimed.delete(this.journal);
  }

  /** The person `actor` acts for, if any. */
  personOf(actor: MutationActor | undefined): string | undefined {
    return actor ? this.options.people.personFor(actor) : undefined;
  }

  /**
   * The person run `runId` works for: its root run's verified actor, mapped. `undefined` for a
   * root with no actor, a delegated root, or a principal that is nobody.
   */
  async personForRun(runId: string): Promise<string | undefined> {
    return (await this.ownerOfRun(runId))?.person;
  }

  /** The person run `runId` works for, with the verified principal of its root run (#1403). */
  private async ownerOfRun(runId: string): Promise<{ person: string; principal: string } | undefined> {
    const seen = new Set<string>();
    let current = runId;
    for (let depth = 0; depth < MAX_RUN_DEPTH; depth++) {
      if (seen.has(current)) return undefined;
      seen.add(current);
      const [created] = await this.options.events.readTypes(current, ["run.created"]);
      if (!created || created.type !== "run.created") return undefined;
      const parent = created.payload.parentRunId;
      if (parent !== undefined) {
        current = parent;
        continue;
      }
      if (created.payload.origin) return undefined;
      // Only the sealed copy names the credential; public metadata is never authority.
      if (!created.executionPayloadRef) return undefined;
      const [sealed] = await executionEvents([created], this.options.execution);
      if (
        !sealed ||
        sealed.type !== "run.created" ||
        sealed.payload.actor?.principalId !== created.payload.actor?.principalId
      )
        return undefined;
      const person = this.personOf(sealed.payload.actor);
      return person === undefined ? undefined : { person, principal: sealed.payload.actor!.principalId };
    }
    return undefined;
  }

  /** What run `runId`, in `place`, may be told: shared entries, and its person's own. */
  async forRun(runId: string, place: MemorySessionPlace): Promise<ScopedMemory> {
    const person = await this.personForRun(runId);
    return selectMemory(await this.entriesFor(person), { person, place });
  }

  /**
   * The brief for a step of run `runId` in `place` (#1396): what the run may be told
   * (`forRun`), composed under the step's budget.
   */
  async briefForRun(
    runId: string,
    place: MemorySessionPlace,
    options: Omit<BriefOptions, "now"> = {},
  ): Promise<MemoryBrief | undefined> {
    return this.briefOf(await this.personForRun(runId), place, options);
  }

  /**
   * The brief for a coordinator thread of `actor` in `place` (#1905): the same brief a step of a
   * run working for `actor`'s person gets, from shared entries and that person's own. An actor that
   * maps to no person is told shared entries only.
   */
  async briefForActor(
    actor: MutationActor,
    place: MemorySessionPlace,
    options: Omit<BriefOptions, "now"> = {},
  ): Promise<MemoryBrief | undefined> {
    this.open();
    return this.briefOf(this.personOf(actor), place, options);
  }

  private async briefOf(
    person: string | undefined,
    place: MemorySessionPlace,
    options: Omit<BriefOptions, "now">,
  ): Promise<MemoryBrief | undefined> {
    const scoped = selectMemory(await this.entriesFor(person), { person, place });
    const counts = await this.countsOrNone(person);
    const brief = composeBrief(scoped.entries, { ...options, now: this.clock.isoNow(), ...(counts ? { counts } : {}) });
    if (brief) await this.recordReads(person, brief.entries);
    return brief;
  }

  /**
   * A search by a step of run `runId` in `place` (#1398): over what the run may be told
   * (`forRun`), exactly what its brief could draw on, private entries only with `allowPrivate`.
   */
  async searchForRun(
    runId: string,
    place: MemorySessionPlace,
    options: Omit<MemorySearchOptions, "now">,
  ): Promise<MemorySearchResult> {
    return this.searchOf(await this.personForRun(runId), place, options);
  }

  /**
   * A search by a coordinator thread of `actor` in `place` (#1905): over exactly what its brief
   * could draw on (`briefForActor`), private entries only with `allowPrivate`.
   */
  async searchForActor(
    actor: MutationActor,
    place: MemorySessionPlace,
    options: Omit<MemorySearchOptions, "now">,
  ): Promise<MemorySearchResult> {
    this.open();
    return this.searchOf(this.personOf(actor), place, options);
  }

  private async searchOf(
    person: string | undefined,
    place: MemorySessionPlace,
    options: Omit<MemorySearchOptions, "now">,
  ): Promise<MemorySearchResult> {
    const scoped = selectMemory(await this.entriesFor(person), { person, place });
    const counts = await this.countsOrNone(person);
    const result = searchMemory(scoped.entries, {
      ...options,
      now: this.clock.isoNow(),
      ...(counts ? { counts } : {}),
    });
    await this.recordReads(person, result.entries);
    return result;
  }

  /**
   * Each entry's two counters (#1404) as `person` can see them: reads from beside each journal,
   * confirmations counted from the journal itself.
   */
  async countsFor(person: string | undefined): Promise<(entryId: string) => MemoryCounts> {
    return (await this.evidenceFor(person)).counts;
  }

  /** The counters, and the pin suggestions a person declined (#1404 part 2), as `person` can see them. */
  private async evidenceFor(person: string | undefined): Promise<{
    counts: (entryId: string) => MemoryCounts;
    declined: (entryId: string) => MemoryPinDecline | undefined;
  }> {
    const workspace = this.options.workspace;
    const sources: { events: MemoryEvent[]; usage: MemoryUsageLog; id: string }[] = [
      { events: await this.journal.read(workspace), usage: this.journal.usage, id: workspace },
    ];
    const home = person !== undefined ? await this.homeFor(person, false) : undefined;
    if (home) sources.push({ events: await home.read(), usage: home.usage, id: home.id });
    const confirmations: Record<string, number> = {};
    const reads: Record<string, { reads: number; lastRead: string }> = {};
    const declines: Record<string, MemoryPinDecline> = {};
    for (const source of sources) {
      for (const [id, n] of Object.entries(memoryConfirmations(source.events)))
        confirmations[id] = (confirmations[id] ?? 0) + n;
      Object.assign(reads, await source.usage.read(source.id));
      Object.assign(declines, await source.usage.declines(source.id));
    }
    return {
      counts: (entryId) => {
        const read = reads[entryId];
        const confirmed = confirmations[entryId] ?? 0;
        if (!read && !confirmed) return NO_MEMORY_COUNTS;
        return { reads: read?.reads ?? 0, ...(read ? { lastRead: read.lastRead } : {}), confirmations: confirmed };
      },
      declined: (entryId) => declines[entryId],
    };
  }

  /** The counters for ranking, or none when they cannot be read: a brief never fails for them. */
  private async countsOrNone(person: string | undefined) {
    try {
      return await this.countsFor(person);
    } catch {
      return undefined;
    }
  }

  /**
   * Count one read of each entry a brief or a search carried, beside the journal that holds it.
   * Advisory: a failure to count is not the step's failure, and is not retried.
   */
  private async recordReads(person: string | undefined, shown: readonly { id: string }[]): Promise<void> {
    if (shown.length === 0) return;
    const at = this.clock.isoNow();
    const ids = shown.map((entry) => entry.id);
    try {
      const workspace = this.options.workspace;
      const live = new Set(Object.keys((await this.journal.state(workspace)).entries));
      const here = ids.filter((id) => live.has(id));
      if (here.length) await this.journal.usage.record(workspace, here, at, live);
      const home = person !== undefined ? await this.homeFor(person, false) : undefined;
      if (home) {
        const homeLive = new Set(Object.keys((await home.state()).entries));
        const there = ids.filter((id) => homeLive.has(id));
        if (there.length) await home.usage.record(home.id, there, at, homeLive);
      }
    } catch {
      // Counts are advisory (`@orrery/store` memory-usage): the step has its brief either way.
    }
  }

  /**
   * The promotion ladder's pass for `person` (#1404), run by consolidation run
   * `consolidationRunId`: each move journaled under the policy's name with its reason and the
   * counts behind it. In two passes, so each change stays within its note's audience: the shared
   * notes alone, from what every reader is told and the shared journal's counters; then the
   * person's own notes, measured over the shared ones held fixed. No private note or counter ever
   * decides a change to a shared note, or appears in its reason.
   *
   * Counters that cannot be read are unknown, not zero: the pass then moves nothing and says why.
   * Never throws for a stop partway: like admission, its result says what moved, and what could
   * not be read back. `options.guard` runs under the journal's lock before each write.
   */
  async promote(
    person: string,
    settings: MemoryPromotionSettings,
    options: MemoryAppendOptions & { consolidationRunId: string },
  ): Promise<MemoryPromotionResult> {
    this.open();
    const message = (error: unknown) => (error instanceof Error ? error.message : String(error));
    const moved: MemoryPromotionMove[] = [];
    const suggestions: MemoryPinSuggestion[] = [];
    const now = this.clock.isoNow();
    for (const pass of promotionPasses(person)) {
      let planned: Awaited<ReturnType<MemoryService["planPass"]>>;
      try {
        // Read after the pass before it wrote: the shared core as it now stands.
        planned = await this.planPass(pass, settings, now);
      } catch (error) {
        return { moved, suggestions, stopped: message(error) };
      }
      suggestions.push(...planned.plan.suggestions);
      const stop = await this.applyMoves(planned.plan.moves, planned.byId, options, moved);
      if (stop) return { moved, suggestions, ...stop };
    }
    return { moved, suggestions };
  }

  /** One of the promotion's passes, planned over the journal as it stands now. */
  private async planPass(pass: PromotionPass, settings: MemoryPromotionSettings, now: string) {
    const entries = (await this.entriesFor(pass.reader)).filter(pass.sees);
    const { counts, declined } = await this.evidenceFor(pass.reader);
    const plan = planPromotion(entries, { now, settings, counts, declined, movable: pass.movable });
    return { plan, byId: new Map(entries.map((entry) => [entry.id, entry])) };
  }

  /**
   * The notes that qualify for the pinned core but are a person's to pin (#1404 part 2), as
   * `actor`'s person would be offered them now under `settings`: the same two passes the
   * promotion makes, planned and not applied. Only a person is offered any, since only a person
   * pins. Counters that cannot be read are unknown: no suggestions, `unknown` says so in a
   * stable sentence safe to show anyone who reads the digest, and `cause` keeps the detail (which
   * can name daemon-local paths) for the daemon's own diagnostics only: never sent.
   */
  async pinSuggestions(
    actor: MutationActor,
    settings: MemoryPromotionSettings,
  ): Promise<{ suggestions: MemoryPinSuggestionView[]; unknown?: string; cause?: string }> {
    this.open();
    const person = this.personOf(actor);
    if (person === undefined) return { suggestions: [] };
    const now = this.clock.isoNow();
    const suggestions: MemoryPinSuggestionView[] = [];
    try {
      for (const pass of promotionPasses(person)) {
        const { plan, byId } = await this.planPass(pass, settings, now);
        for (const suggestion of plan.suggestions) {
          const entry = byId.get(suggestion.entryId);
          if (entry) suggestions.push({ entry, reason: suggestion.reason, counts: suggestion.counts });
        }
      }
    } catch (error) {
      return {
        suggestions: [],
        unknown: MEMORY_SUGGESTIONS_UNKNOWN,
        cause: error instanceof Error ? error.message : String(error),
      };
    }
    return { suggestions };
  }

  /**
   * A person declines a pin suggestion (#1404 part 2): it is not suggested or pinned by the policy
   * again until later work confirms the note once more. Kept beside the note's journal with its
   * read counter, never in the journal: it changes no entry. Only a person, over a note they may
   * change.
   */
  async declinePin(actor: MutationActor, entryId: string): Promise<void> {
    const person = this.requirePerson(actor);
    const target = await this.find(entryId);
    this.mayChangeOwner(person, target.owner, entryId);
    if (target.entry?.status !== "active" || target.entry.level !== "L1")
      refuse("not-suggested", `entry ${entryId} is not an unpinned active note`, { entryId });
    const { counts } = await this.evidenceFor(person);
    const decline = { at: this.clock.isoNow(), confirmations: counts(entryId).confirmations };
    const live = new Set(Object.keys((await this.journalState(target.journalId)).entries));
    if (target.journalId.startsWith("home:")) {
      const home = await this.openHome();
      await home.usage.decline(home.id, entryId, decline, live);
    } else await this.journal.usage.decline(target.journalId, entryId, decline, live);
    this.changed([target.owner]);
  }

  /** Journal `moves` in order into `moved`; on a stop, why, and what could not be read back. */
  private async applyMoves(
    moves: readonly MemoryPromotionMove[],
    byId: ReadonlyMap<string, MemoryEntry>,
    options: MemoryAppendOptions & { consolidationRunId: string },
    moved: MemoryPromotionMove[],
  ): Promise<{ stopped: string; uncertain?: string[] } | undefined> {
    const message = (error: unknown) => (error instanceof Error ? error.message : String(error));
    const origin = { kind: "policy" as const, policy: MEMORY_PROMOTION_POLICY, runId: options.consolidationRunId };
    for (const move of moves) {
      const entry = byId.get(move.entryId)!;
      let journalId: string | undefined;
      let refusedByGuard = false;
      const guard = options.guard;
      try {
        journalId = await this.journalFor(entry);
        await this.append(
          journalId,
          move.kind === "fade"
            ? {
                type: "memory.marked-stale",
                origin,
                payload: { entryId: move.entryId, reason: `faded: ${move.reason}` },
              }
            : {
                type: "memory.level-moved",
                origin,
                payload: {
                  entryId: move.entryId,
                  from: move.from,
                  to: move.to,
                  reason: `${move.kind === "pin" ? "pinned" : "unpinned"}: ${move.reason}`,
                },
              },
          guard
            ? {
                guard: () => {
                  try {
                    guard();
                  } catch (error) {
                    refusedByGuard = true;
                    throw error;
                  }
                },
              }
            : {},
          [entry.owner],
        );
        moved.push(move);
      } catch (error) {
        const stopped = message(error);
        if (refusedByGuard || journalId === undefined) return { stopped };
        // Refused or lost after the check: ask the journal whether this move is there.
        try {
          const type = move.kind === "fade" ? "memory.marked-stale" : "memory.level-moved";
          const written = (await this.journalEvents(journalId)).some(
            (event) =>
              event.type === type &&
              event.payload.entryId === move.entryId &&
              event.origin.kind === "policy" &&
              event.origin.runId === options.consolidationRunId,
          );
          if (written) moved.push(move);
          return { stopped };
        } catch {
          return { stopped, uncertain: [move.entryId] };
        }
      }
    }
    return undefined;
  }

  /**
   * A note an agent step of run `runId` proposes with `memory_propose` (#1401): always a
   * proposal, private, inferred, placed where the run works (its repo when the run's scope names
   * one, else the project), and sourced to the run. It stays in the run's own audience until a
   * person accepts it: it is the own entry of the person the run works for, so no other reader
   * lists it, and a run that works for nobody (a bounded client's, a delegated one) cannot
   * propose at all. The caller redacts the text first; the agent's output is untrusted.
   * `options.guard` runs under the journal's lock just before the write.
   */
  async proposeFromRun(
    runId: string,
    agentId: string,
    place: MemorySessionPlace,
    write: { kind: MemoryKind; text: string; why?: string | undefined; topic?: string | undefined },
    options: MemoryAppendOptions = {},
  ): Promise<MemoryEntry> {
    this.open();
    const kind = MemoryKindSchema.parse(write.kind);
    const topic = write.topic === undefined ? undefined : MemoryTopicSchema.parse(write.topic);
    const person = await this.personForRun(runId);
    if (person === undefined)
      return refuse("not-a-person", "only a run working for a person may propose a note", { runId });
    const now = this.clock.isoNow();
    const origin = { kind: "agent" as const, actor: agentId, runId };
    const entry: MemoryEntry = {
      id: newId("mem", this.clock.now()),
      kind,
      owner: { kind: "user", principal: person },
      place:
        place.repo !== undefined ? { kind: "repo", repo: place.repo } : { kind: "project", workspace: place.workspace },
      text: write.text,
      ...(write.why !== undefined ? { why: write.why } : {}),
      ...(topic !== undefined ? { topic } : {}),
      sources: [{ kind: "run", ref: runId, at: now }],
      trust: "inferred",
      level: "L1",
      status: "proposed",
      visibility: "private",
      validFrom: now,
      supersedes: [],
      copies: [],
      origin,
      createdAt: now,
      updatedAt: now,
    };
    const event = await this.append(
      this.options.workspace,
      { type: "memory.added", origin, payload: { entry } },
      options,
      [entry.owner],
    );
    return (event as Extract<MemoryEvent, { type: "memory.added" }>).payload.entry;
  }

  /**
   * A note a coordinator thread of `actor` proposes with `memory_propose` (#1905): like a step's
   * (`proposeFromRun`), always a proposal, private, inferred, the own entry of `actor`'s person and
   * placed where the thread works (the repo when its scope names one, else the project). It is
   * sourced to the thread's tool call (`event`, `<threadId>/<callId>`), so the journal can be asked
   * whether a write whose answer was lost landed (`coordinatorProposal`). Nothing here admits it:
   * it waits for a person under every `memory.admission` method. An actor that maps to no person
   * cannot propose. The text is the agent's and untrusted: `options.secrets` are redacted from the
   * text and why by the journal, and a topic holding one is dropped. `options.guard` runs under the
   * journal's lock just before the write.
   */
  async proposeFromCoordinator(
    actor: MutationActor,
    from: { threadId: string; callId: string; agentId?: string | undefined },
    place: MemorySessionPlace,
    write: { kind: MemoryKind; text: string; why?: string | undefined; topic?: string | undefined },
    options: MemoryAppendOptions = {},
  ): Promise<MemoryEntry> {
    this.open();
    const kind = MemoryKindSchema.parse(write.kind);
    const parsedTopic = write.topic === undefined ? undefined : MemoryTopicSchema.parse(write.topic);
    const secrets = options.secrets ?? [];
    const topic =
      parsedTopic !== undefined && secrets.some((secret) => secretIn(parsedTopic, secret)) ? undefined : parsedTopic;
    const person = this.personOf(actor);
    if (person === undefined)
      return refuse("not-a-person", "only a coordinator working for a person may propose a note", {
        threadId: from.threadId,
      });
    const now = this.clock.isoNow();
    const origin = { kind: "agent" as const, ...(from.agentId !== undefined ? { actor: from.agentId } : {}) };
    const entry: MemoryEntry = {
      id: newId("mem", this.clock.now()),
      kind,
      owner: { kind: "user", principal: person },
      place:
        place.repo !== undefined ? { kind: "repo", repo: place.repo } : { kind: "project", workspace: place.workspace },
      text: write.text,
      ...(write.why !== undefined ? { why: write.why } : {}),
      ...(topic !== undefined ? { topic } : {}),
      sources: [{ kind: "event", ref: coordinatorSourceRef(from.threadId, from.callId), at: now }],
      trust: "inferred",
      level: "L1",
      status: "proposed",
      visibility: "private",
      validFrom: now,
      supersedes: [],
      copies: [],
      origin,
      createdAt: now,
      updatedAt: now,
    };
    const event = await this.append(
      this.options.workspace,
      { type: "memory.added", origin, payload: { entry } },
      options,
      [entry.owner],
    );
    return (event as Extract<MemoryEvent, { type: "memory.added" }>).payload.entry;
  }

  /**
   * The entry the workspace journal holds as proposed by coordinator call `callId` of thread
   * `threadId`, if any: how a proposal whose write failed after it may have landed is reconciled.
   */
  async coordinatorProposal(threadId: string, callId: string): Promise<MemoryEntry | undefined> {
    this.open();
    const ref = coordinatorSourceRef(threadId, callId);
    for (const event of await this.journal.read(this.options.workspace))
      if (event.type === "memory.added" && event.payload.entry.sources.some((s) => s.kind === "event" && s.ref === ref))
        return event.payload.entry;
    return undefined;
  }

  /**
   * Who a consolidation of the request run `runId` (#1402) works for, the notes it is shown and
   * reconciled with (those the run's person may see in `place`, of any status but superseded), and
   * which of them it may replace or confirm.
   * `undefined` when the run works for nobody: its record is consolidated for no one.
   */
  async consolidationReader(
    runId: string,
    place: MemorySessionPlace,
  ): Promise<
    { person: string; principal: string; entries: MemoryEntry[]; writable: (entry: MemoryEntry) => boolean } | undefined
  > {
    this.open();
    const owner = await this.ownerOfRun(runId);
    if (owner === undefined) return undefined;
    const { person, principal } = owner;
    const scoped = selectMemory(
      await this.entriesFor(person),
      { person, place },
      { statuses: ["active", "stale", "proposed"] },
    );
    // Overridden entries are still notes the person has: a candidate repeating one adds nothing.
    return {
      person,
      principal,
      entries: [...scoped.entries, ...scoped.overridden.map((item) => item.entry)],
      // A consolidation writes to the workspace journal only: a user's note placed everywhere is
      // kept in their home, where it can be neither replaced nor confirmed by one.
      writable: (entry) => !(entry.owner.kind === "user" && entry.place.kind === "everywhere"),
    };
  }

  /** Whether the workspace journal holds a consolidation under `key` (#1402). */
  async consolidated(key: string): Promise<boolean> {
    this.open();
    return (await this.journal.state(this.options.workspace)).consolidated[key] !== undefined;
  }

  /**
   * Write what survived a consolidation's check (#1402) for the person request run `runId` works
   * for, as one `memory.consolidated` event in the workspace journal, so it lands whole or not at
   * all: each `add`, `update` and `supersede` as a proposal (private to that person, inferred,
   * placed where the run works, sourced to the events it cites, an `update` or `supersede` naming
   * the note it would replace), and each `confirm` as a confirmation of an active note. Nothing
   * here makes a note active: that is the admission policy's (#1403).
   *
   * `options.key` names the request and its evidence (`MemoryEvidenceResult.key`); the journal
   * takes each key once, so a consolidation retried after it was written (a crash before it was
   * acknowledged, a restart) writes nothing and answers `replayed`. `options.guard` runs under the
   * journal's lock just before the write; when it throws, nothing is written. A candidate whose
   * note is no longer one it may replace or confirm is left out and reported in `refused`.
   *
   * The text is the consolidator's and untrusted: `options.secrets` are redacted from it, and a
   * topic holding one is dropped.
   */
  async consolidate(
    runId: string,
    place: MemorySessionPlace,
    check: ConsolidationCheck,
    options: MemoryAppendOptions & { agentId: string; consolidationRunId: string; key: string },
  ): Promise<{
    proposed: string[];
    confirmed: string[];
    refused: { index: number; reason: string }[];
    replayed: boolean;
  }> {
    this.open();
    const person = await this.personForRun(runId);
    if (person === undefined)
      return refuse("not-a-person", "only a run working for a person is consolidated", { runId });
    const owner: MemoryOwner = { kind: "user", principal: person };
    const origin = { kind: "agent" as const, actor: options.agentId, runId: options.consolidationRunId };
    const secrets = options.secrets ?? [];
    const workspace = this.options.workspace;
    const write = (payload: { key: string; entries: MemoryEntry[]; confirmed: string[] }) =>
      this.journal.appendConsolidation(
        workspace,
        { type: "memory.consolidated", origin, payload },
        {
          ...(options.secrets ? { secrets: options.secrets } : {}),
          ...(options.guard ? { guard: options.guard } : {}),
        },
      );
    const replayed = { proposed: [], confirmed: [], refused: [], replayed: true };
    // The journal may move between reading it and writing (a person's edit): build again then.
    for (let attempt = 0; ; attempt++) {
      const state = await this.journal.state(workspace);
      // Written before but perhaps never acknowledged: make sure it is on disk, and change nothing.
      if (state.consolidated[options.key]) {
        await write({ key: options.key, entries: [], confirmed: [] });
        return replayed;
      }
      const refused: { index: number; reason: string }[] = [];
      const entries: MemoryEntry[] = [];
      const confirmed: string[] = [];
      const owners: MemoryOwner[] = [owner];
      const now = this.clock.isoNow();
      const usable = (entryId: string, index: number, statuses: readonly MemoryEntry["status"][]) => {
        const target = state.entries[entryId];
        const reason = !target
          ? `entry ${entryId} is not kept where this consolidation writes`
          : target.owner.kind === "user" && target.owner.principal !== person
            ? `entry ${entryId} is another person's`
            : !statuses.includes(target.status)
              ? `entry ${entryId} is ${target.status}`
              : undefined;
        if (reason) refused.push({ index, reason });
        else owners.push(target!.owner);
        return reason === undefined;
      };
      for (const candidate of check.kept) {
        if (candidate.action === "confirm") {
          if (usable(candidate.entry, candidate.index, ["active"])) confirmed.push(candidate.entry);
          continue;
        }
        if (candidate.entry !== undefined && !usable(candidate.entry, candidate.index, ["active", "stale"])) continue;
        const topic =
          candidate.topic !== undefined && !secrets.some((secret) => secretIn(candidate.topic!, secret))
            ? MemoryTopicSchema.parse(candidate.topic)
            : undefined;
        entries.push({
          id: newId("mem", this.clock.now()),
          kind: MemoryKindSchema.parse(candidate.kind),
          owner,
          place:
            place.repo !== undefined
              ? { kind: "repo", repo: place.repo }
              : { kind: "project", workspace: place.workspace },
          text: candidate.text,
          ...(candidate.why !== undefined ? { why: candidate.why } : {}),
          ...(topic !== undefined ? { topic } : {}),
          sources: [...candidate.sources],
          trust: "inferred",
          level: "L1",
          status: "proposed",
          visibility: "private",
          validFrom: now,
          supersedes: [],
          ...(candidate.entry !== undefined ? { replaces: candidate.entry } : {}),
          copies: [],
          origin,
          createdAt: now,
          updatedAt: now,
        });
      }
      try {
        const { fresh } = await write({ key: options.key, entries, confirmed });
        if (!fresh) return replayed;
        this.changed(owners);
        return { proposed: entries.map((entry) => entry.id), confirmed, refused, replayed: false };
      } catch (error) {
        // Only the journal's refusal (it moved, or took the key meanwhile) is tried again; a guard
        // that refused, or any other failure, ends the write with nothing written.
        if (!(error instanceof OrreryError && error.code === "MEMORY_INVALID") || attempt >= 2) throw error;
      }
    }
  }

  /** The current entries of the workspace journal and, for the home's person, the home's. */
  async entriesFor(person: string | undefined): Promise<MemoryEntry[]> {
    const entries = memoryEntries(await this.journal.state(this.options.workspace));
    const home = person !== undefined ? await this.homeFor(person, false) : undefined;
    return home ? [...entries, ...memoryEntries(await home.state())] : entries;
  }

  /**
   * Every entry `actor` may see, whatever its status or place: shared entries, and its person's
   * own. Another person's entries are never listed, and nobody sees shared entries only (#1397).
   */
  async list(actor: MutationActor): Promise<MemoryEntry[]> {
    this.open();
    const person = this.personOf(actor);
    return (await this.entriesFor(person))
      .filter((entry) => entry.owner.kind === "shared" || entry.owner.principal === person)
      .sort((a, b) => (a.createdAt < b.createdAt ? -1 : a.createdAt > b.createdAt ? 1 : a.id < b.id ? -1 : 1));
  }

  /** One entry `actor` may see, or `not-found`: another person's entry is not found either. */
  async get(actor: MutationActor, entryId: string): Promise<MemoryEntry> {
    const found = (await this.list(actor)).find((entry) => entry.id === entryId);
    return found ?? refuse("not-found", `no memory entry ${entryId}`, { entryId });
  }

  /**
   * The moves an entry `actor` may see has made, oldest first (#1407), or `not-found` exactly as
   * `get` answers. Whether it is still there is decided by the same read of the journal its moves
   * come from, so a forget that lands after `get` ends the history too, its purge done or not. Whose
   * it is never changes, so that is `get`'s to decide.
   */
  async history(actor: MutationActor, entryId: string): Promise<MemoryMove[]> {
    await this.get(actor, entryId);
    const { journalId } = await this.find(entryId);
    const moves = memoryMoves(await this.journalEvents(journalId), entryId);
    return moves.length > 0 ? moves : refuse("not-found", `no memory entry ${entryId}`, { entryId });
  }

  /**
   * Called after each change this service makes (an add, a level move, a forget, a purge), with
   * when it was made and whose entries it touched. The owners are for deciding who may hear of
   * it (`sees`); they are never sent on: a listener re-reads what its reader may see.
   */
  onChange(listener: (change: MemoryChange) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /**
   * Whether `change` can alter what `actor` sees through `list` (#1397): it touched a shared
   * entry, or one of the actor's person's own. Another person's change is not even an event to
   * them: hearing that one happened, and when, is itself something about that person's memory.
   */
  sees(actor: MutationActor | undefined, change: MemoryChange): boolean {
    const person = this.personOf(actor);
    return change.owners.some(
      (owner) => owner.kind === "shared" || (person !== undefined && owner.principal === person),
    );
  }

  /**
   * A new entry. From a person: active at once, trust `stated`. From any other principal: a
   * proposal, and shared only.
   */
  async add(actor: MutationActor, write: MemoryWrite, options: MemoryAppendOptions = {}): Promise<MemoryEntry> {
    return this.addEntry(actor, write, [], options);
  }

  /** A new entry that replaces `entryId`, in the same journal. Only a person, over an entry they may change. */
  async supersede(
    actor: MutationActor,
    entryId: string,
    write: MemoryWrite,
    options: MemoryAppendOptions = {},
  ): Promise<MemoryEntry> {
    const person = this.requirePerson(actor);
    const target = await this.find(entryId);
    this.mayChangeOwner(person, target.owner, entryId);
    return this.addEntry(actor, write, [entryId], options, target.journalId, [target.owner]);
  }

  /**
   * Admit, by the owner's chosen admission method (#1403, `memory.admission`), the proposals a
   * consolidation just wrote: each the method admits becomes active, recorded as its policy's
   * (`origin.kind: policy`) and undoable from the digest; the rest wait for a person. One
   * activation per note, each under the journal's lock after `options.guard`.
   *
   * It never throws for a stop partway (a pause, a change of method, consolidation turned off, a
   * failed write): it returns what is known. `admitted` holds only activations the journal
   * confirms; `stopped` says why it stopped; the rest are in `waiting`. A write that failed in a
   * way that leaves its outcome unknown is re-read from the journal, and only when that read fails
   * too is the note reported in `uncertain`. A proposal that is no longer one (a person acted
   * first) is left alone.
   *
   * A proposal the journal holds as held (#1941, a `memory.held` record) waits for a person whatever
   * the method says and whether or not a gate is given: the hold is a fact of the note, and the
   * journal itself refuses any activation of it but a person's.
   *
   * With `options.gate` (the `memory.admitting` gate, experimental flag `hooks`), each note the method
   * would admit, and that is not held already, is asked about just before its activation. A hold
   * is appended to the journal as `memory.held`, by the gate's id and fixed codes only, before
   * anything else is admitted; a hold that cannot be written stops admission, so no later note is
   * admitted past it. The gate is never asked about a note the method does not admit: it can only
   * say no.
   */
  async admit(
    proposed: readonly string[],
    context: MemoryAdmissionContext,
    options: MemoryAppendOptions & {
      consolidationRunId: string;
      method: MemoryAdmissionMethodName;
      gate?: MemoryAdmittingGate | undefined;
    },
  ): Promise<MemoryAdmissionResult> {
    this.open();
    const workspace = this.options.workspace;
    const method = MEMORY_ADMISSION_METHODS[options.method];
    const admitted: string[] = [];
    const waiting: { entryId: string; reason: string }[] = [];
    const uncertain: string[] = [];
    const held: MemoryAdmissionHeld[] = [];
    const withHeld = <T extends object>(result: T): T & { held?: MemoryAdmissionHeld[] } =>
      held.length ? { ...result, held } : result;
    const message = (error: unknown) => (error instanceof Error ? error.message : String(error));
    for (const [index, entryId] of proposed.entries()) {
      let refusedByGuard = false;
      try {
        const state = await this.journal.state(workspace);
        const entry = state.entries[entryId];
        if (!entry) continue;
        // Held before (#1941): a person's, whatever the method says or is wired now. Not asked again.
        const prior = state.held[entryId];
        if (prior) {
          waiting.push({ entryId, reason: heldReason(prior) });
          held.push(heldBy(entryId, prior));
          continue;
        }
        const decision = await Promise.resolve(method.decide(entry, context));
        if (!decision.admit || !("policy" in method)) {
          waiting.push({ entryId, reason: decision.admit ? "the method names no policy" : decision.reason });
          continue;
        }
        if (options.gate) {
          const hold = await this.admittingHold(entry, options.gate, options.consolidationRunId);
          if (hold) {
            waiting.push({ entryId, reason: heldReason(hold) });
            held.push(heldBy(entryId, hold));
            continue;
          }
        }
        const guard = options.guard;
        await this.append(
          workspace,
          {
            type: "memory.activated",
            origin: { kind: "policy", policy: method.policy, runId: options.consolidationRunId },
            payload: { entryId },
          },
          guard
            ? {
                guard: () => {
                  try {
                    guard();
                  } catch (error) {
                    refusedByGuard = true;
                    throw error;
                  }
                },
              }
            : {},
          [entry.owner],
        );
        admitted.push(entryId);
      } catch (error) {
        const stopped = message(error);
        // Refused before the write: nothing was written. Otherwise ask the journal what it holds.
        if (refusedByGuard) waiting.push({ entryId, reason: `admission stopped: ${stopped}` });
        else
          try {
            const written = (await this.journal.read(workspace)).some(
              (event) =>
                event.type === "memory.activated" &&
                event.payload.entryId === entryId &&
                event.origin.kind === "policy" &&
                event.origin.runId === options.consolidationRunId,
            );
            if (written) admitted.push(entryId);
            else waiting.push({ entryId, reason: `admission stopped: ${stopped}` });
          } catch {
            uncertain.push(entryId);
          }
        for (const rest of proposed.slice(index + 1))
          waiting.push({ entryId: rest, reason: `admission stopped: ${stopped}` });
        return withHeld({ admitted, waiting, ...(uncertain.length ? { uncertain } : {}), stopped });
      }
    }
    return withHeld({ admitted, waiting });
  }

  /**
   * Whether the `memory.admitting` gate holds `entry` (#1941), and the hold, appended to the journal
   * as `memory.held`. A gate that throws holds. A hold that cannot be written throws
   * `HoldNotRecorded`, which stops admission.
   */
  private async admittingHold(
    entry: MemoryEntry,
    gate: MemoryAdmittingGate,
    runId: string,
  ): Promise<Omit<MemoryHold, "at"> | undefined> {
    let verdict: MemoryAdmittingVerdict;
    try {
      verdict = await gate(entry);
    } catch {
      verdict = { hold: true, gate: "hooks", failed: true, failure: "HOOK_GATE_THREW" };
    }
    if (!verdict.hold) return undefined;
    const hold = {
      gate: verdict.gate.slice(0, 64) || "(unknown)",
      failed: verdict.failed,
      ...(verdict.failure === undefined || verdict.failure === "" ? {} : { failure: verdict.failure.slice(0, 64) }),
    };
    try {
      await this.append(
        this.options.workspace,
        { type: "memory.held", origin: { kind: "system", runId }, payload: { entryId: entry.id, ...hold } },
        {},
        [entry.owner],
      );
    } catch {
      throw new HoldNotRecorded(entry.id, hold.gate);
    }
    return hold;
  }

  /**
   * A person accepts a proposal (#1403): it becomes active with trust `confirmed` and the person
   * recorded, and replaces the note it names, if any. With `text` in other words, the person's
   * wording is kept instead (trust `stated`): one new note that supersedes the proposal and the note
   * it names, in a single journal event, so an interrupted accept changes neither. Only a person,
   * over a proposal that is theirs or shared, and a replaced note they may change too.
   */
  async accept(
    actor: MutationActor,
    entryId: string,
    options: MemoryAppendOptions & { text?: string } = {},
  ): Promise<MemoryEntry> {
    const person = this.requirePerson(actor);
    const target = await this.find(entryId);
    this.mayChangeOwner(person, target.owner, entryId);
    const entry = target.entry!;
    if (entry.status !== "proposed")
      refuse("not-proposed", `entry ${entryId} is ${entry.status}, not a proposal`, { entryId });
    const owners: MemoryOwner[] = [target.owner];
    if (entry.replaces !== undefined) {
      const replaced = (await this.journalState(target.journalId)).entries[entry.replaces];
      if (!replaced || (replaced.status !== "active" && replaced.status !== "stale"))
        refuse("replaced-gone", `the note ${entry.replaces} it would replace is no longer active; reject it instead`, {
          entryId,
        });
      this.mayChangeOwner(person, replaced!.owner, entry.replaces);
      owners.push(replaced!.owner);
    }
    const text = options.text?.trim();
    if (text && text !== entry.text)
      return this.addEntry(
        actor,
        {
          kind: entry.kind,
          text,
          ...(entry.why !== undefined ? { why: entry.why } : {}),
          ...(entry.topic !== undefined ? { topic: entry.topic } : {}),
          owner: entry.owner.kind === "user" ? "user" : "shared",
          place: entry.place,
          visibility: entry.visibility,
        },
        entry.replaces !== undefined ? [entryId, entry.replaces] : [entryId],
        options,
        target.journalId,
        owners,
      );
    await this.append(
      target.journalId,
      { type: "memory.activated", origin: this.origin(actor), payload: { entryId } },
      options.guard ? { guard: options.guard } : {},
      owners,
    );
    return (await this.find(entryId)).entry!;
  }

  /** A person rejects a proposal (#1403): it is forgotten, and its text purged. */
  async reject(actor: MutationActor, entryId: string): Promise<{ forgotten: boolean; purged: number }> {
    const person = this.requirePerson(actor);
    const target = await this.find(entryId, { forgotten: true });
    this.mayChangeOwner(person, target.owner, entryId);
    if (target.live && target.entry!.status !== "proposed")
      refuse("not-proposed", `entry ${entryId} is ${target.entry!.status}, not a proposal`, { entryId });
    return this.forget(actor, entryId);
  }

  /**
   * Undo an admission the policy made (#1403): the note is forgotten and its text purged, so it is
   * gone from the next brief. Only a person, over their own note, and only while it is still the
   * policy's: a note a person has since accepted, changed or replaced is theirs to forget.
   */
  async undo(actor: MutationActor, entryId: string): Promise<{ forgotten: boolean; purged: number }> {
    const person = this.requirePerson(actor);
    const target = await this.find(entryId);
    this.mayChangeOwner(person, target.owner, entryId);
    const entry = target.entry!;
    const admission = (await this.journalEvents(target.journalId)).findLast(
      (event) => event.type === "memory.activated" && event.payload.entryId === entryId,
    );
    if (entry.status !== "active" || admission?.origin.kind !== "policy")
      refuse("not-admitted", `entry ${entryId} was not admitted by the policy, or is no longer as it admitted it`, {
        entryId,
      });
    return this.forget(actor, entryId);
  }

  /**
   * What was learned for `actor` in a period (#1403): the notes the admission policy made active,
   * each with whether it can still be undone, and the proposals still waiting for a person. Read
   * when asked; Orrery has no clock of its own to send it weekly.
   */
  async digest(actor: MutationActor, options: { since?: string; until?: string } = {}): Promise<MemoryDigest> {
    this.open();
    const person = this.personOf(actor);
    const until = options.until ?? this.clock.isoNow();
    const since = options.since ?? new Date(Date.parse(until) - MEMORY_DIGEST_PERIOD_MS).toISOString();
    const workspace = this.options.workspace;
    const state = await this.journal.state(workspace);
    const mine = (owner: MemoryOwner) => owner.kind === "shared" || owner.principal === person;
    const admitted: { entryId: string; at: string; entry?: MemoryEntry; undoable: boolean }[] = [];
    // Who owns each entry, from its add: a purge keeps the owner, so a forgotten admission is
    // shown only to whom the note was shown before.
    const owners = new Map<string, MemoryOwner>();
    for (const event of await this.journal.read(workspace)) {
      if (event.type === "memory.added") owners.set(event.payload.entry.id, event.payload.entry.owner);
      else if (event.type === "memory.consolidated")
        for (const added of event.payload.entries) owners.set(added.id, added.owner);
      else if (event.type === "memory.redacted") {
        const payload = event.payload;
        if (payload.was === "memory.added") owners.set(payload.entry.id, payload.entry.owner);
        else if (payload.was === "memory.consolidated")
          for (const added of payload.entries) owners.set(added.id, added.owner);
      }
      if (event.type !== "memory.activated" || event.origin.kind !== "policy") continue;
      if (event.at < since || event.at > until) continue;
      const entry = state.entries[event.payload.entryId];
      const owner = entry?.owner ?? owners.get(event.payload.entryId);
      if (owner === undefined || !mine(owner)) continue;
      admitted.push({
        entryId: event.payload.entryId,
        at: event.at,
        ...(entry ? { entry } : {}),
        undoable: entry?.status === "active",
      });
    }
    const waiting = memoryEntries(state).filter(
      (entry) => entry.status === "proposed" && mine(entry.owner) && entry.createdAt <= until,
    );
    // Which of them a `memory.admitting` gate held (#1941), from the journal: only what this
    // reader is shown waiting.
    const held = waiting.flatMap((entry) => {
      const hold = state.held[entry.id];
      return hold ? [{ entryId: entry.id, ...hold }] : [];
    });
    return { since, until, admitted, waiting, ...(held.length ? { held } : {}) };
  }

  /** Move an entry to L3, the pinned core. Only a person. `reason` is redacted like an entry's text. */
  async pin(actor: MutationActor, entryId: string, options: MemoryLevelOptions = {}): Promise<MemoryEvent> {
    return this.moveLevel(actor, entryId, "L3", options.reason ?? "pinned by hand", options);
  }

  /** Move a pinned entry back to L1. Only a person. */
  async unpin(actor: MutationActor, entryId: string, options: MemoryLevelOptions = {}): Promise<MemoryEvent> {
    return this.moveLevel(actor, entryId, "L1", options.reason ?? "unpinned by hand", options);
  }

  /**
   * Forget an entry and purge its content from the stored journal: what a person asks for when
   * they say forget. Only a person, over an entry they may change.
   */
  async forget(actor: MutationActor, entryId: string): Promise<{ forgotten: boolean; purged: number }> {
    const person = this.requirePerson(actor);
    const target = await this.find(entryId, { forgotten: true });
    this.mayChangeOwner(person, target.owner, entryId);
    let forgotten = false;
    if (target.live) {
      await this.append(
        target.journalId,
        { type: "memory.forgotten", origin: this.origin(actor), payload: { entryId } },
        {},
        [target.owner],
      );
      forgotten = true;
    }
    // Idempotent: a forget whose purge failed is finished by asking again.
    return { forgotten, purged: await this.purge(target.journalId, entryId, target.owner) };
  }

  private async moveLevel(
    actor: MutationActor,
    entryId: string,
    to: MemoryLevel,
    reason: string,
    options: MemoryAppendOptions,
  ) {
    const person = this.requirePerson(actor);
    this.refuseSecrets(actor, [], options);
    const target = await this.find(entryId);
    this.mayChangeOwner(person, target.owner, entryId);
    return this.append(
      target.journalId,
      {
        type: "memory.level-moved",
        origin: this.origin(actor),
        payload: { entryId, from: target.entry!.level, to, reason },
      },
      options,
      [target.owner],
    );
  }

  private async addEntry(
    actor: MutationActor,
    write: MemoryWrite,
    supersedes: string[],
    options: MemoryAppendOptions,
    sameJournalAs?: string,
    replacedOwners: MemoryOwner[] = [],
  ): Promise<MemoryEntry> {
    this.open();
    const person = this.personOf(actor);
    const kind = MemoryKindSchema.parse(write.kind);
    const place = MemoryPlaceSchema.parse(write.place);
    const topic = write.topic === undefined ? undefined : MemoryTopicSchema.parse(write.topic);
    const visibility = MemoryVisibilitySchema.parse(write.visibility ?? "private");
    if (place.kind === "project" && place.workspace !== this.options.workspace)
      refuse("other-workspace", "a project entry here is placed in this workspace", { workspace: place.workspace });
    if (place.kind === "repo" && place.repo !== this.options.repo?.())
      refuse("other-repo", "a repo entry here is placed in this workspace's configured repository");
    let owner: MemoryOwner = { kind: "shared" };
    if (write.owner === "user") {
      if (person === undefined)
        return refuse("not-a-person", "only a person has their own memory", { principalId: actor.principalId });
      owner = { kind: "user", principal: person };
    }
    this.refuseSecrets(actor, [topic, ...Object.values(place), ...Object.values(owner)], options);
    const now = this.clock.isoNow();
    const entry: MemoryEntry = {
      id: newId("mem", this.clock.now()),
      kind,
      owner,
      place,
      text: write.text,
      ...(write.why !== undefined ? { why: write.why } : {}),
      ...(topic !== undefined ? { topic } : {}),
      sources: [{ kind: "statement", ref: actor.principalId, at: now }],
      trust: "stated",
      level: "L1",
      status: person !== undefined ? "active" : "proposed",
      visibility,
      validFrom: now,
      supersedes,
      copies: [],
      origin: this.origin(actor),
      createdAt: now,
      updatedAt: now,
    };
    const journalId = await this.journalFor(entry);
    if (sameJournalAs !== undefined && journalId !== sameJournalAs)
      refuse(
        "other-journal",
        "a replacement keeps the owner and place kind of the entry it replaces; copy it instead",
        {
          entryId: supersedes[0],
        },
      );
    const event = await this.append(
      journalId,
      { type: "memory.added", origin: entry.origin, payload: { entry } },
      options,
      // A replacement also changes the replaced entry's status, which its owner's readers see.
      [owner, ...replacedOwners],
    );
    return (event as Extract<MemoryEvent, { type: "memory.added" }>).payload.entry;
  }

  private origin(actor: MutationActor) {
    return { kind: "person" as const, actor: actor.principalId };
  }

  private requirePerson(actor: MutationActor): string {
    this.open();
    const person = this.personOf(actor);
    if (person === undefined)
      return refuse("not-a-person", "only a person may change an entry; anyone else may only propose one", {
        principalId: actor.principalId,
      });
    return person;
  }

  private mayChangeOwner(person: string, owner: MemoryOwner, entryId: string): void {
    if (owner.kind === "user" && owner.principal !== person)
      refuse("not-yours", `entry ${entryId} is another person's`, { entryId });
  }

  /**
   * Refuse a write whose stored metadata would hold one of the write's secrets: the journal
   * redacts text, why, quotes and reasons, and nothing else. Ids and sources are made here from
   * the actor, which is checked too.
   */
  private refuseSecrets(actor: MutationActor, metadata: unknown[], options: MemoryAppendOptions): void {
    const secrets = options.secrets ?? [];
    const values = [actor.principalId, ...metadata].filter((value): value is string => typeof value === "string");
    if (values.some((value) => secrets.some((secret) => secretIn(value, secret))))
      refuse("secret-in-metadata", "a memory entry's topic, place or owner cannot hold a secret");
  }

  /** The journal an entry belongs in: the person's home for a user entry placed everywhere. */
  private async journalFor(entry: MemoryEntry): Promise<string> {
    if (entry.owner.kind !== "user" || entry.place.kind !== "everywhere") return this.options.workspace;
    const home = await this.homeFor(entry.owner.principal, true);
    return `home:${home!.id}`;
  }

  /**
   * Entry `entryId`, its owner and the journal it is in. With `forgotten`, also an entry that was
   * forgotten (`live: false`), whose owner is read from the add the journal still holds, whole or
   * redacted.
   */
  private async find(
    entryId: string,
    options: { forgotten?: boolean } = {},
  ): Promise<{ entry?: MemoryEntry; owner: MemoryOwner; journalId: string; live: boolean }> {
    // The workspace journal first, tombstones included; the home is opened only when the entry is
    // not there, so a home that cannot be opened never blocks a workspace entry.
    const look = async (
      id: string,
      read: () => Promise<MemoryEvent[]>,
      stateOf: () => Promise<MemoryState>,
    ): Promise<{ entry?: MemoryEntry; owner: MemoryOwner; journalId: string; live: boolean } | undefined> => {
      const state = await stateOf();
      const entry = state.entries[entryId];
      if (entry) return { entry, owner: entry.owner, journalId: id, live: true };
      if (!options.forgotten || !state.forgotten[entryId]) return undefined;
      for (const event of await read()) {
        // An entry is added alone, or among a consolidation's proposals (#1402), whole or redacted.
        const added: { id: string; owner: MemoryOwner }[] =
          event.type === "memory.added"
            ? [event.payload.entry]
            : event.type === "memory.consolidated"
              ? event.payload.entries
              : event.type === "memory.redacted"
                ? event.payload.was === "memory.added"
                  ? [event.payload.entry]
                  : event.payload.was === "memory.consolidated"
                    ? event.payload.entries
                    : []
                : [];
        const found = added.find((entry) => entry.id === entryId);
        if (found) return { owner: found.owner, journalId: id, live: false };
      }
      return undefined;
    };
    const workspace = this.options.workspace;
    const here = await look(
      workspace,
      () => this.journal.read(workspace),
      () => this.journal.state(workspace),
    );
    if (here) return here;
    if (this.options.home) {
      const home = await this.openHome();
      const there = await look(
        `home:${home.id}`,
        () => home.read(),
        () => home.state(),
      );
      if (there) return there;
    }
    return refuse("not-found", `no memory entry ${entryId}`, { entryId });
  }

  private async journalState(journalId: string): Promise<MemoryState> {
    return journalId.startsWith("home:") ? (await this.openHome()).state() : this.journal.state(journalId);
  }

  private async journalEvents(journalId: string): Promise<MemoryEvent[]> {
    return journalId.startsWith("home:") ? (await this.openHome()).read() : this.journal.read(journalId);
  }

  private async append(
    journalId: string,
    input: MemoryEventInput,
    options: MemoryAppendOptions,
    owners: MemoryOwner[],
  ) {
    const event = journalId.startsWith("home:")
      ? await (await this.openHome()).append(input, options)
      : await this.journal.append(journalId, input, options);
    this.changed(owners);
    return event;
  }

  private async purge(journalId: string, entryId: string, owner: MemoryOwner): Promise<number> {
    const purged = journalId.startsWith("home:")
      ? await (await this.openHome()).purge(entryId)
      : await this.journal.purge(journalId, entryId);
    if (purged) this.changed([owner]);
    // Its read counter goes with it; advisory, so a failure here leaves only a count of an id.
    try {
      if (journalId.startsWith("home:")) {
        const home = await this.openHome();
        await home.usage.forget(home.id, entryId);
      } else await this.journal.usage.forget(journalId, entryId);
    } catch {
      // The next read count write keeps only live entries and drops it then.
    }
    return purged;
  }

  private changed(owners: MemoryOwner[]): void {
    const change: MemoryChange = { at: this.clock.isoNow(), owners };
    for (const listener of [...this.listeners]) {
      try {
        listener(change);
      } catch {
        // A listener's failure is its own: the change is made and stays made.
      }
    }
  }

  /** The home of `person`, when one is configured and it is theirs. */
  private async homeFor(person: string, required: boolean): Promise<UserMemoryHome | undefined> {
    const home = this.options.home ? await this.openHome() : undefined;
    if (home && home.owner === person) return home;
    if (required) refuse("no-home", "user memory placed everywhere is not kept here", { person });
    return undefined;
  }

  private openHome(): Promise<UserMemoryHome> {
    if (!this.options.home) return refuse("no-home", "user memory placed everywhere is not kept here");
    this.home ??= this.options.home().catch((error: unknown) => {
      this.home = undefined;
      throw error;
    });
    return this.home;
  }

  private open(): void {
    if (this.closed) refuse("closed", "this memory service was closed");
  }
}

/** Whether `secret`, as run redaction sees it, appears in `text`. */
/** The source a coordinator's proposal cites: the thread and the tool call that made it (#1905). */
export function coordinatorSourceRef(threadId: string, callId: string): string {
  return `${threadId}/${callId}`;
}

function secretIn(text: string, secret: unknown): boolean {
  if (typeof secret === "string") return secret.length > 0 && text.includes(secret);
  if (typeof secret === "number" || typeof secret === "boolean") return text.includes(String(secret));
  if (Array.isArray(secret)) return secret.some((value) => secretIn(text, value));
  if (secret && typeof secret === "object")
    return Object.entries(secret).some(([key, value]) => secretIn(text, key) || secretIn(text, value));
  return false;
}
