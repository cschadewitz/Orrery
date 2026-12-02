/**
 * MemoryService (#1395, incubating flag `project-memory`; ADR 0012): the only writer of project
 * memory, as `PlanService` is of the plan, and the one place that decides whose run this is.
 *
 * **Who a run works for.** The person comes from the verified `actor` on the root run's
 * `run.created`, found by following `parentRunId` from any child, and is mapped from that
 * principal by `MemoryPeople` (configuration the daemon supplies). Never from workflow vars,
 * params or any field a caller writes: nothing here takes a person from its input. Today a run is
 * one of:
 * - started by a verified principal (a daemon client): its root carries `actor`;
 * - started in process by the CLI (`orca run`): its root has no actor;
 * - delegated from another daemon (#883): its root carries `origin`, and its actor is the parent
 *   daemon's enrolment principal, which is not a person here (delegation across daemons is #1410).
 * ORCA has no schedule or trigger that starts runs on its own yet, so "a run nobody started by
 * hand" is today exactly a root with no actor or with an origin. Both work for nobody and read
 * shared entries only, and so does a root whose principal maps to no person.
 *
 * **Who may write what.** A write is made by a verified principal (`MutationActor`). A principal
 * that maps to a person makes explicit entries that are active at once with trust `stated`, and
 * may supersede, pin, unpin and forget entries that are shared or their own. Any other principal
 * may only propose a shared entry. The journal records the principal on every event
 * (`origin.actor`).
 *
 * **Where an entry is kept.** A user's entry placed everywhere lives in that user's user-memory
 * home (store/user-memory-home.ts), opened on first use and only when one is configured; every
 * other entry lives in the workspace store's journal, under the workspace identity. A
 * supersede stays in the journal of the entry it replaces.
 *
 * **One writer.** One service per journal in a process: a second is refused until the first is
 * closed. Across processes the journal's own sequence check keeps every append consistent.
 *
 * With the flag off nothing constructs this (`createMemoryService` returns `undefined`).
 */
import {
  featureEnabled,
  memoryEntries,
  MemoryKindSchema,
  MemoryPlaceSchema,
  MemoryTopicSchema,
  MemoryVisibilitySchema,
  newId,
  OrcaError,
  selectMemory,
  systemClock,
  type Clock,
  type MemoryEntry,
  type MemoryEvent,
  type MemoryEventInput,
  type MemoryKind,
  type MemoryLevel,
  type MemoryOwner,
  type MemoryPlace,
  type MemorySessionPlace,
  type MemoryVisibility,
  type MutationActor,
  type OrcaEvent,
  type ScopedMemory,
} from "@orca/core";
import type { MemoryAppendOptions, MemoryJournal, UserMemoryHome } from "@orca/store";

/** Maps a verified principal to the person it works for. Configuration, so per-person memory is additive. */
export interface MemoryPeople {
  /** The person `principalId` acts for, or `undefined`: it then reads and writes shared entries only. */
  personFor(principalId: string): string | undefined;
}

/**
 * Daemon-owner-only user memory: every principal in `principals` is the daemon owner, `owner`;
 * every other principal is nobody.
 */
export function daemonOwnerPeople(owner: string, principals: Iterable<string>): MemoryPeople {
  const set = new Set(principals);
  return { personFor: (principalId) => (set.has(principalId) ? owner : undefined) };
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
  events: { readTypes(runId: string, types: readonly OrcaEvent["type"][]): Promise<OrcaEvent[]> };
  /** The workspace identity: the workspace journal's id and every `project` place here. */
  workspace: string;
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
  throw new OrcaError("MEMORY_INVALID", message, { reason, ...details });
};

/** Constructs the service only with project memory on and a store that keeps a memory journal. */
export function createMemoryService(
  options: Omit<MemoryServiceOptions, "journal"> & { journal: MemoryJournal | undefined },
): MemoryService | undefined {
  if (!featureEnabled("project-memory") || !options.journal) return undefined;
  return new MemoryService({ ...options, journal: options.journal });
}

export class MemoryService {
  private readonly journal: MemoryJournal;
  private readonly clock: Clock;
  private home: Promise<UserMemoryHome> | undefined;
  private closed = false;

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
    return actor ? this.options.people.personFor(actor.principalId) : undefined;
  }

  /**
   * The person run `runId` works for: its root run's verified actor, mapped. `undefined` for a
   * root with no actor, a delegated root, or a principal that is nobody.
   */
  async personForRun(runId: string): Promise<string | undefined> {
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
      return this.personOf(created.payload.actor);
    }
    return undefined;
  }

  /** What run `runId`, in `place`, may be told: shared entries, and its person's own. */
  async forRun(runId: string, place: MemorySessionPlace): Promise<ScopedMemory> {
    const person = await this.personForRun(runId);
    return selectMemory(await this.entriesFor(person), { person, place });
  }

  /** The current entries of the workspace journal and, for the home's person, the home's. */
  async entriesFor(person: string | undefined): Promise<MemoryEntry[]> {
    const entries = memoryEntries(await this.journal.state(this.options.workspace));
    const home = person !== undefined ? await this.homeFor(person, false) : undefined;
    return home ? [...entries, ...memoryEntries(await home.state())] : entries;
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
    this.mayChange(person, target.entry);
    return this.addEntry(actor, write, [entryId], options, target.journalId);
  }

  /** Move an entry to L3, the pinned core. Only a person. */
  async pin(actor: MutationActor, entryId: string, reason = "pinned by hand"): Promise<MemoryEvent> {
    return this.moveLevel(actor, entryId, "L3", reason);
  }

  /** Move a pinned entry back to L1. Only a person. */
  async unpin(actor: MutationActor, entryId: string, reason = "unpinned by hand"): Promise<MemoryEvent> {
    return this.moveLevel(actor, entryId, "L1", reason);
  }

  /**
   * Forget an entry and purge its content from the stored journal: what a person asks for when
   * they say forget. Only a person, over an entry they may change.
   */
  async forget(actor: MutationActor, entryId: string): Promise<MemoryEvent> {
    const person = this.requirePerson(actor);
    const target = await this.find(entryId);
    this.mayChange(person, target.entry);
    const event = await this.append(target.journalId, {
      type: "memory.forgotten",
      origin: this.origin(actor),
      payload: { entryId },
    });
    await this.purge(target.journalId, entryId);
    return event;
  }

  private async moveLevel(actor: MutationActor, entryId: string, to: MemoryLevel, reason: string) {
    const person = this.requirePerson(actor);
    const target = await this.find(entryId);
    this.mayChange(person, target.entry);
    return this.append(target.journalId, {
      type: "memory.level-moved",
      origin: this.origin(actor),
      payload: { entryId, from: target.entry.level, to, reason },
    });
  }

  private async addEntry(
    actor: MutationActor,
    write: MemoryWrite,
    supersedes: string[],
    options: MemoryAppendOptions,
    sameJournalAs?: string,
  ): Promise<MemoryEntry> {
    this.open();
    const person = this.personOf(actor);
    const kind = MemoryKindSchema.parse(write.kind);
    const place = MemoryPlaceSchema.parse(write.place);
    const topic = write.topic === undefined ? undefined : MemoryTopicSchema.parse(write.topic);
    const visibility = MemoryVisibilitySchema.parse(write.visibility ?? "private");
    if (place.kind === "project" && place.workspace !== this.options.workspace)
      refuse("other-workspace", "a project entry here is placed in this workspace", { workspace: place.workspace });
    let owner: MemoryOwner = { kind: "shared" };
    if (write.owner === "user") {
      if (person === undefined)
        return refuse("not-a-person", "only a person has their own memory", { principalId: actor.principalId });
      owner = { kind: "user", principal: person };
    }
    // Ids, topics and places are not scanned for secrets by the journal (`MemoryAppendOptions`):
    // ids and sources are made here, places are checked above, and a topic naming one is refused.
    if (topic !== undefined && options.secrets?.some((secret) => secretIn(topic, secret)))
      refuse("secret-in-topic", "a memory topic cannot hold a secret");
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

  private mayChange(person: string, entry: MemoryEntry): void {
    if (entry.owner.kind === "user" && entry.owner.principal !== person)
      refuse("not-yours", `entry ${entry.id} is another person's`, { entryId: entry.id });
  }

  /** The journal an entry belongs in: the person's home for a user entry placed everywhere. */
  private async journalFor(entry: MemoryEntry): Promise<string> {
    if (entry.owner.kind !== "user" || entry.place.kind !== "everywhere") return this.options.workspace;
    const home = await this.homeFor(entry.owner.principal, true);
    return `home:${home!.id}`;
  }

  /** The current entry `entryId`, and the journal it is in. */
  private async find(entryId: string): Promise<{ entry: MemoryEntry; journalId: string }> {
    const workspace = await this.journal.state(this.options.workspace);
    const here = workspace.entries[entryId];
    if (here) return { entry: here, journalId: this.options.workspace };
    const home = this.options.home ? await this.openHome() : undefined;
    const there = home ? (await home.state()).entries[entryId] : undefined;
    if (there && home) return { entry: there, journalId: `home:${home.id}` };
    return refuse("not-found", `no memory entry ${entryId}`, { entryId });
  }

  private async append(journalId: string, input: MemoryEventInput, options: MemoryAppendOptions = {}) {
    if (journalId.startsWith("home:")) return (await this.openHome()).append(input, options);
    return this.journal.append(journalId, input, options);
  }

  private async purge(journalId: string, entryId: string): Promise<number> {
    if (journalId.startsWith("home:")) return (await this.openHome()).purge(entryId);
    return this.journal.purge(journalId, entryId);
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
function secretIn(text: string, secret: unknown): boolean {
  if (typeof secret === "string") return secret.length > 0 && text.includes(secret);
  if (typeof secret === "number" || typeof secret === "boolean") return text.includes(String(secret));
  if (Array.isArray(secret)) return secret.some((value) => secretIn(text, value));
  if (secret && typeof secret === "object")
    return Object.entries(secret).some(([key, value]) => secretIn(text, key) || secretIn(text, value));
  return false;
}
