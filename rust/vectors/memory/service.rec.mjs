// The memory service's answers: walks over made-up calls on the real `MemoryService`, with a workspace
// journal in memory, a user-memory home on disk, runs that several people started, and a clock the
// walk moves. Then the memory tools' server, and what a step's brief may cover.
//
// A call names an entry by the order it was made in (`#7`), so each side finds it among its own ids.
// `$new` is a new entry's id, and `$now` the time. Fields come out in the order of their names, since
// the order of a typed object's fields may differ. What is kept by id comes out as a list, in its order.
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { checkConsolidation, newId, OrreryError } from "@orrery/core";
import { briefScope, MemoryService, memoryToolsServer } from "@orrery/engine";
import { memoryStores, openUserMemoryHome } from "@orrery/store";
import { seeded } from "../../tools/vectors/run.mjs";

const WORKSPACE = "0b8d5c2e-5a3f-4c4e-9f1a-2d6b7e8c9a01";
const ELSEWHERE = "1a2b3c4d-1a2b-4c3d-8e9f-0a1b2c3d4e5f";
const REPO = "github.com/o/r";
const OWNER = "local-owner";
const RILEY = "riley";
const START = Date.UTC(2026, 0, 5, 9);
const DAY = 86_400_000;

/** Who calls. The owner has three credentials that count and one that no longer does. */
const ACTORS = {
  owner: { principalId: OWNER, credentialId: "cred-app" },
  phone: { principalId: OWNER, credentialId: "cred-phone" },
  loopback: { principalId: "local-unauthenticated" },
  riley: { principalId: RILEY, credentialId: "cred-riley" },
  revoked: { principalId: OWNER, credentialId: "cred-old" },
  bot: { principalId: "adapter-bot", credentialId: "cred-bot" },
};
const PEOPLE = {
  "local-owner/cred-app": OWNER,
  "local-owner/cred-phone": OWNER,
  "local-unauthenticated/": OWNER,
  "riley/cred-riley": RILEY,
};
const people = { personFor: (actor) => PEOPLE[`${actor.principalId}/${actor.credentialId ?? ""}`] };

/** The runs there are: `actor` is sealed, `publicActor` stands in the public log only. */
const RUNS = {
  run_owner: { actor: "owner" },
  run_owner_child: { parent: "run_owner", actor: "bot" },
  run_owner_grandchild: { parent: "run_owner_child" },
  run_loopback: { actor: "loopback" },
  run_riley: { actor: "riley" },
  run_riley_child: { parent: "run_riley", actor: "owner" },
  run_bot: { actor: "bot" },
  run_revoked: { actor: "revoked" },
  run_nobody: {},
  run_unsealed: { publicActor: "owner" },
  run_delegated: { actor: "owner", origin: true },
  run_orphan: { parent: "run_missing" },
  run_circle_a: { parent: "run_circle_b" },
  run_circle_b: { parent: "run_circle_a" },
};
/** Longer than a person is looked for up `parentRunId`. */
const DEEP = 65;

/** Time stands still in a call, and each id made in it still comes after the one before. */
class WalkClock {
  constructor() {
    this.time = START;
    this.made = 0;
  }
  now() {
    return this.time + this.made++;
  }
  isoNow() {
    return new Date(this.time).toISOString();
  }
}

/** The workspace's journal, which fails where a call says, or changes just before a call's first write. */
class WalkJournal {
  constructor(inner) {
    this.inner = inner;
    this.arm({});
    const usage = inner.usage;
    const counted =
      (name) =>
      async (...args) => {
        if (this.faults.usage) throw new Error("the counters are gone");
        if (this.faults.forgetUsage && name === "forget") throw new Error("the counters are gone");
        return usage[name](...args);
      };
    this.usage = Object.fromEntries(
      ["read", "record", "forget", "declines", "decline"].map((name) => [name, counted(name)]),
    );
  }
  /** `faults` and `race` of a call; `outside` journals an event as another process would. */
  arm(faults, race, outside) {
    this.faults = faults;
    this.race = race;
    this.outside = outside;
    this.appends = 0;
    this.failed = false;
  }
  async write(work) {
    const race = this.race;
    this.race = undefined;
    if (race) await this.outside(race);
    const nth = this.appends++;
    if (this.faults.append === nth) {
      this.failed = true;
      throw new Error("the disk is full");
    }
    const written = await work();
    if (this.faults.late === nth) {
      this.failed = true;
      throw new Error("the answer was lost");
    }
    return written;
  }
  append(id, input, options) {
    return this.write(() => this.inner.append(id, input, options));
  }
  appendConsolidation(id, input, options) {
    return this.write(() => this.inner.appendConsolidation(id, input, options));
  }
  async read(id) {
    if (this.faults.read || (this.faults.readAfter && this.failed)) throw new Error("the journal is gone");
    return this.inner.read(id);
  }
  async state(id) {
    if (this.faults.state) throw new Error("the journal is gone");
    return this.inner.state(id);
  }
  async purge(id, entryId) {
    if (this.faults.purge) throw new Error("the disk went away");
    return this.inner.purge(id, entryId);
  }
}

const refusal = (error) => ({
  ...(typeof error.code === "string" ? { code: error.code } : {}),
  message: error.message,
  ...(error.details === undefined ? {} : { details: error.details }),
});

/** `value` with each object's keys in order, but for an error's details, which stay as they are. */
function inOrder(value) {
  if (Array.isArray(value)) return value.map(inOrder);
  if (value === null || typeof value !== "object") return value;
  const keys = Object.keys(value).sort();
  return Object.fromEntries(keys.map((key) => [key, key === "details" ? value[key] : inOrder(value[key])]));
}

const ownerName = (owner) => (owner.kind === "shared" ? "shared" : owner.principal);
const countsOf = ({ reads, lastRead, confirmations }) => [reads, lastRead ?? null, confirmations];

/** A walk being played. */
class Walk {
  static async open(input) {
    const walk = new Walk();
    walk.input = input;
    walk.clock = new WalkClock();
    walk.stores = memoryStores(walk.clock);
    walk.raw = walk.stores.memory;
    walk.journal = new WalkJournal(walk.raw);
    /** The entries made so far, by id. */
    walk.known = [];
    walk.dir = await mkdtemp(join(tmpdir(), "orrery-walk-"));
    if (input.home) walk.home = await walk.openHome();
    for (const [runId, run] of Object.entries(RUNS)) await walk.startRun(runId, run);
    if (input.deep) {
      await walk.startRun("run_deep_0", RUNS.run_owner);
      for (let i = 1; i < DEEP; i++) await walk.startRun(`run_deep_${i}`, { parent: `run_deep_${i - 1}` });
    }
    walk.serve();
    return walk;
  }

  openHome() {
    return openUserMemoryHome(join(this.dir, "home"), this.input.home, { clock: this.clock });
  }

  async startRun(runId, { actor, publicActor, parent, origin }) {
    const { execution, events } = this.stores;
    const run = { workflowId: "wf", workflowVersion: "1", vars: {} };
    if (actor || parent) await execution.putInputs({ runId, ...run, sensitiveNames: [], secrets: [] });
    const by = ACTORS[actor ?? publicActor];
    await events.append({
      type: "run.created",
      runId,
      payload: {
        ...run,
        workspace: { hostId: "local", cwd: "/w" },
        ...(by ? { actor: by } : {}),
        ...(parent ? { parentRunId: parent } : {}),
        ...(origin ? { origin: { workspaceId: ELSEWHERE, runId: "run_01HZY0000000000000000000AA" } } : {}),
      },
    });
  }

  serve() {
    this.memory = new MemoryService({
      journal: this.journal,
      events: this.stores.events,
      execution: this.stores.execution,
      workspace: WORKSPACE,
      people,
      clock: this.clock,
      ...(this.input.repo ? { repo: () => this.input.repo } : {}),
      ...(this.input.home
        ? {
            home: async () => {
              if (this.journal.faults.home) throw new Error("the home cannot be opened");
              return this.openHome();
            },
          }
        : {}),
    });
    this.memory.onChange((change) => {
      const seen = Object.keys(ACTORS).filter((name) => this.memory.sees(ACTORS[name], change));
      if (this.memory.sees(undefined, change)) seen.push("nobody");
      this.told.push({ at: change.at, owners: change.owners.map(ownerName), seen });
    });
  }

  async close() {
    this.memory.close();
    await rm(this.dir, { recursive: true, force: true });
  }

  resolve(value) {
    if (Array.isArray(value)) return value.map((item) => this.resolve(item));
    if (value !== null && typeof value === "object")
      return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, this.resolve(item)]));
    if (value === "$new") return newId("mem", this.clock.now());
    if (value === "$now") return this.clock.isoNow();
    const nth = typeof value === "string" ? /^#(\d+)$/.exec(value) : null;
    return nth ? (this.known[Number(nth[1])] ?? "mem_none") : value;
  }

  /** The events of both journals, as they are stored. */
  async stored() {
    return [await this.raw.read(WORKSPACE), this.home ? await this.home.read() : []];
  }

  /** The entries of both journals, by id. */
  async entries() {
    const states = [await this.raw.state(WORKSPACE), ...(this.home ? [await this.home.state()] : [])];
    return Object.assign({}, ...states.map((state) => state.entries));
  }

  /** Journal `events` as another process would, and say how each was answered. */
  async outside(events) {
    for (const { home, ...event } of events) {
      try {
        const input = this.resolve(event);
        await (home ? this.home.append(input) : this.raw.append(WORKSPACE, input));
        this.outsiders.push(null);
      } catch (error) {
        this.outsiders.push(refusal(error));
      }
    }
  }

  /** Say how `call`, made while another waits for a gate, was answered. */
  async insider(call) {
    this.outsiders.push(
      await Promise.resolve(call).then(
        () => null,
        (error) => refusal(error),
      ),
    );
  }

  /** One call: what it answered, or how it was refused, and what else came of it. */
  async play(given) {
    const { op, faults = {}, race, ...rest } = given;
    const call = this.resolve(rest);
    this.told = [];
    this.outsiders = [];
    this.guarded = 0;
    this.extra = {};
    this.journal.arm(faults, race, (events) => this.outside(events));
    let answer;
    try {
      answer = { answer: (await OPS[op](this, call)) ?? null };
    } catch (error) {
      answer = { refused: refusal(error) };
    }
    this.journal.arm({});
    for (const events of await this.stored())
      for (const event of events) {
        const { payload } = event;
        const added = payload.entry ? [payload.entry] : (payload.entries ?? []);
        for (const { id } of added) if (!this.known.includes(id)) this.known.push(id);
      }
    return {
      ...answer,
      ...this.extra,
      ...(this.told.length ? { told: this.told } : {}),
      ...(this.guarded ? { guarded: this.guarded } : {}),
      ...(this.outsiders.length ? { outside: this.outsiders } : {}),
    };
  }

  /** The ids of `entries`, each only when it is as the journal holds it now; whole otherwise. */
  async shown(entries) {
    const held = await this.entries();
    return entries.map((entry) => (isDeepStrictEqual(entry, held[entry.id]) ? entry.id : entry));
  }

  /** What a write takes besides what it writes. */
  options({ secrets, guard }) {
    return {
      ...(secrets ? { secrets } : {}),
      ...(guard
        ? {
            guard: () => {
              if (this.guarded++ < guard.after) return;
              throw guard.code ? new OrreryError(guard.code, guard.message) : new Error(guard.message);
            },
          }
        : {}),
    };
  }

  /** Both journals, the workspace's folded, and the counters beside each. */
  async end() {
    const [workspace, home] = await this.stored();
    const counters = async (log, id) => [
      Object.entries(await log.read(id)).map(([id, { reads, lastRead }]) => [id, reads, lastRead]),
      Object.entries(await log.declines(id)).map(([id, { at, confirmations }]) => [id, at, confirmations]),
    ];
    const usage = (log, id) => counters(log, id).catch((error) => ({ refused: refusal(error) }));
    const state = async (from) => {
      const { nextSeq, entries, forgotten, placeholders, consolidated, held } = await from.state(WORKSPACE);
      return {
        nextSeq,
        entries: Object.values(entries).map(({ id, status, level, trust, updatedAt, ...entry }) => [
          [id, status, level, trust, updatedAt, entry.lastConfirmed ?? null],
          [entry.supersedes, entry.supersededBy ?? null, entry.replaces ?? null, entry.copyOf ?? null, entry.copies],
        ]),
        forgotten: Object.entries(forgotten),
        placeholders: Object.keys(placeholders),
        consolidated: Object.entries(consolidated),
        held: Object.entries(held),
      };
    };
    const events = (journal) => journal.map(({ id: _, ...event }) => event);
    return {
      journal: events(workspace),
      state: await state(this.raw),
      usage: await usage(this.raw.usage, WORKSPACE),
      ...(this.home
        ? {
            home: events(home),
            homeState: await state(this.home),
            homeUsage: await usage(this.home.usage, this.home.id),
          }
        : {}),
    };
  }

  /** `value` as it is compared: ids by the order they were made in, and no path of this machine. */
  written(value) {
    const text = JSON.stringify(inOrder(value))
      .replace(/mem_[0-9A-HJKMNP-TV-Z]{26}/g, (id) => {
        const nth = this.known.indexOf(id);
        return nth < 0 ? "(an entry that was not kept)" : `#${nth}`;
      })
      .replaceAll(this.dir, "(dir)")
      .replaceAll(this.home?.id ?? "(no home)", "(home)");
    return JSON.parse(text);
  }
}

/** The methods, each as a call asks it. */
const OPS = {
  wait: (walk, { ms }) => void (walk.clock.time += ms),
  journal: (walk, { events }) => walk.outside(events),
  /** The home's counters become unreadable, or start again. */
  counters: (walk, { damaged }) => {
    const file = join(walk.dir, "home", "memory", "usage", `${walk.home.id}.json`);
    return damaged ? writeFile(file, "{").catch(() => undefined) : rm(file, { force: true });
  },
  close: (walk) => walk.memory.close(),
  open: (walk) => walk.serve(),

  personOf: (walk, { as }) => walk.memory.personOf(ACTORS[as]),
  personForRun: (walk, { run }) => walk.memory.personForRun(run),
  add: (walk, call) => walk.memory.add(ACTORS[call.as], call.write, walk.options(call)),
  supersede: (walk, call) => walk.memory.supersede(ACTORS[call.as], call.id, call.write, walk.options(call)),
  accept: (walk, call) =>
    walk.memory.accept(ACTORS[call.as], call.id, {
      ...(call.text === undefined ? {} : { text: call.text }),
      ...walk.options(call),
    }),
  reject: (walk, { as, id }) => walk.memory.reject(ACTORS[as], id),
  undo: (walk, { as, id }) => walk.memory.undo(ACTORS[as], id),
  forget: (walk, { as, id }) => walk.memory.forget(ACTORS[as], id),
  async pin(walk, call) {
    const reason = call.reason === undefined ? {} : { reason: call.reason };
    const { id: _, ...event } = await walk.memory[call.to](ACTORS[call.as], call.id, {
      ...reason,
      ...walk.options(call),
    });
    return event;
  },
  declinePin: (walk, { as, id }) => walk.memory.declinePin(ACTORS[as], id),
  proposeFromRun: (walk, call) =>
    walk.memory.proposeFromRun(call.run, "claude-code", call.place, call.note, walk.options(call)),
  proposeFromCoordinator: (walk, call) =>
    walk.memory.proposeFromCoordinator(ACTORS[call.as], call.from, call.place, call.note, walk.options(call)),
  coordinatorProposal: (walk, { threadId, callId }) => walk.memory.coordinatorProposal(threadId, callId),

  list: async (walk, { as }) => walk.shown(await walk.memory.list(ACTORS[as])),
  get: (walk, { as, id }) => walk.memory.get(ACTORS[as], id),
  entriesFor: async (walk, { person }) => walk.shown(await walk.memory.entriesFor(person)),
  async forRun(walk, { run, place }) {
    const { entries, overridden, conflicts } = await walk.memory.forRun(run, place);
    const over = await walk.shown(overridden.map(({ entry }) => entry));
    return { entries: await walk.shown(entries), overridden: over.map((id, i) => [id, overridden[i].by]), conflicts };
  },
  brief: (walk, { run, as, place, options }) =>
    run === undefined
      ? walk.memory.briefForActor(ACTORS[as], place, options)
      : walk.memory.briefForRun(run, place, options),
  search: (walk, { run, as, place, options }) =>
    run === undefined
      ? walk.memory.searchForActor(ACTORS[as], place, options)
      : walk.memory.searchForRun(run, place, options),
  async countsFor(walk, { person }) {
    const counts = await walk.memory.countsFor(person);
    return walk.known.map((id) => [id, countsOf(counts(id))]);
  },
  async digest(walk, { as, period }) {
    const { since, until, admitted, waiting, held } = await walk.memory.digest(ACTORS[as], period);
    const gone = admitted.filter(({ entry }) => !entry).map(({ entryId }) => entryId);
    return {
      since,
      until,
      admitted: admitted.map(({ entryId, at, undoable }) => [entryId, at, undoable]),
      entries: await walk.shown(admitted.flatMap(({ entry }) => entry ?? [])),
      gone,
      waiting: await walk.shown(waiting),
      held: held ?? null,
    };
  },

  async promote(walk, { person, settings, run, ...call }) {
    const { moved, suggestions, ...stop } = await walk.memory.promote(person, settings, {
      consolidationRunId: run,
      ...walk.options(call),
    });
    return {
      moved: moved.map(({ kind, entryId, reason, counts }) => [kind, entryId, reason, countsOf(counts)]),
      suggestions: suggestions.map(({ entryId, reason, counts }) => [entryId, reason, countsOf(counts)]),
      ...stop,
    };
  },
  async pinSuggestions(walk, { as, settings }) {
    const { suggestions, ...unknown } = await walk.memory.pinSuggestions(ACTORS[as], settings);
    const entries = await walk.shown(suggestions.map(({ entry }) => entry));
    return {
      suggestions: suggestions.map(({ reason, counts }, i) => [entries[i], reason, countsOf(counts)]),
      ...unknown,
    };
  },

  async consolidationReader(walk, { run, place }) {
    const reader = await walk.memory.consolidationReader(run, place);
    if (!reader) return undefined;
    const { person, principal, entries, writable } = reader;
    return { person, principal, entries: await walk.shown(entries), writable: entries.map(writable) };
  },
  consolidated: (walk, { key }) => walk.memory.consolidated(key),
  /** Checked as a consolidation checks its agent's answer, or as `check` says. */
  async consolidate(walk, { run, place, record, candidates, check: made, key, consolidation, ...call }) {
    let check = made;
    if (!check) {
      const reader = await walk.memory.consolidationReader(run, place);
      const evidence = walk.input.records[record];
      check = checkConsolidation(
        candidates,
        evidence,
        reader?.entries ?? [],
        reader ? { writable: reader.writable } : {},
      );
      const kept = check.kept.map(({ index, action, entry }) => [index, action, entry ?? null]);
      walk.extra.checked = { kept, dropped: check.dropped };
    }
    return walk.memory.consolidate(run, place, check, {
      agentId: "memory-keeper",
      consolidationRunId: consolidation,
      key,
      ...walk.options(call),
    });
  },
  admit(walk, { proposed, place, record, owner, method, consolidation, gate, ...call }) {
    const asked = [];
    const ask = async ({ id, kind, owner, place, level, text }) => {
      const { meanwhile, person, ...verdict } = gate[Math.min(asked.length, gate.length - 1)];
      asked.push([id, kind, owner.kind, place.kind, level, text]);
      if (meanwhile) await walk.outside(meanwhile);
      if (person) await walk.insider(OPS[person.op](walk, { as: person.as, id }));
      return verdict;
    };
    if (gate) walk.extra.asked = asked;
    return walk.memory.admit(
      proposed,
      { place, evidence: walk.input.records[record], owner },
      { consolidationRunId: consolidation, method, ...(gate ? { gate: ask } : {}), ...walk.options(call) },
    );
  },
};

const SECRET = "hunter2-abc123";
const TEXTS = [
  "Use pnpm, not npm, to install packages",
  "Run the unit tests before every commit",
  "Reviews are short and name the file",
  "The staging database is read only",
  "Écris les messages de commit en français, s'il te plaît",
  "ΟΔΟΣ und Straße: keep İstanbul as it is spelled",
  "Release notes go under docs/releases 🚀",
  `Deploy with the key ${SECRET} from the vault`,
  "Set the flag to true on port 8443, and to 1.5 elsewhere",
  "Tabs\tand\u00a0odd\u2003spaces \ufeff are\nkept in the text",
];
const TOPICS = ["package-manager", "tests", "reviews", "release-notes"];
const KINDS = ["preference", "convention", "lesson", "person", "rationale", "context"];
const SECRETS = [
  [SECRET],
  [SECRET],
  ["pnpm", "npm"],
  [{ vault: { deploy: SECRET, port: 8443 } }, null, ""],
  [8443, true, 1.5],
  [["shared"]],
  ["everywhere", "project"],
  [{ tests: null }],
  [OWNER],
  [{ "": "database" }],
];
const HERE = [{ workspace: WORKSPACE, repo: REPO }, { workspace: WORKSPACE }];
const OTHERS = [{ workspace: WORKSPACE, repo: "github.com/o/other" }, { workspace: ELSEWHERE }, { workspace: "" }];
/** Whose record is whose: the person, and the principal their runs were started by. */
const RECORDS = {
  owner: { person: OWNER, principal: OWNER },
  loopback: { person: OWNER, principal: "local-unauthenticated" },
  riley: { person: RILEY, principal: RILEY },
};
const REFUSALS = [
  { code: "CANCELLED", message: "the consolidation was cancelled" },
  { code: "NOT_SUPPORTED", message: "memory consolidation was turned off before the write" },
  { code: "MEMORY_INVALID", message: "the turn ended" },
  { message: "the call ended before it was written" },
];

/** The walks that are kept: of the first 1000, those that together meet the most answers and refusals. */
const WALKS = [123, 163, 185, 227, 250, 339, 355, 463, 511, 564, 612, 619, 653, 675, 757, 883];

/** What a walk makes more of, by the name of the call. */
const MOODS = {
  mixed: {},
  learning: { add: 0.5, consolidate: 2.5, admit: 1.5, undo: 2.5, accept: 1.5, promote: 2, digest: 2, wait: 1.5 },
  reading: { add: 1.3, pin: 3, brief: 2, search: 2, promote: 2, pinSuggestions: 2, declinePin: 2, confirm: 3 },
  rough: { forget: 1.5, admit: 2, consolidate: 1.5, digest: 1.5, countsFor: 3, counters: 6, close: 6 },
};

/** Makes up the calls of a walk while it is played, leaning towards ones that succeed. */
class Caller {
  constructor(random, walk, mood = "mixed") {
    this.random = random;
    this.walk = walk;
    this.mood = mood;
    const shares = MOODS[mood];
    this.table = Object.entries(this.calls).map(([name, [weight, make]]) => [weight * (shares[name] ?? 1), make]);
    this.total = this.table.reduce((sum, [weight]) => sum + weight, 0);
    this.step = 0;
    /** What the last consolidation proposed, and how to admit it. */
    this.waiting = undefined;
    this.keys = ["req_0:3:none"];
    this.proposed = [{ threadId: "thr_0", callId: "call_0" }];
  }
  chance(share) {
    return this.random() < share;
  }
  int(below) {
    return Math.floor(this.random() * below);
  }
  pick(items) {
    return items[this.int(items.length)];
  }
  /** `{ [key]: value() }` in this share of calls. */
  some(share, key, value) {
    return this.chance(share) ? { [key]: value() } : {};
  }

  person() {
    return this.chance(0.75) ? this.pick(["owner", "owner", "phone", "loopback"]) : "riley";
  }
  as() {
    return this.chance(0.85) ? this.person() : this.pick(["bot", "revoked"]);
  }
  place() {
    return this.chance(0.93) ? this.pick(HERE) : this.pick(OTHERS);
  }
  run() {
    return this.chance(0.8)
      ? this.pick(["run_owner", "run_owner", "run_owner_child", "run_loopback", "run_riley", "run_owner_grandchild"])
      : this.anyRun();
  }
  anyRun() {
    return this.pick([
      ...Object.keys(RUNS),
      "run_missing",
      ...(this.walk.input.deep ? ["run_deep_63", "run_deep_64"] : []),
    ]);
  }
  text() {
    if (this.chance(0.03)) return this.pick(["", "   "]);
    if (this.chance(this.mood === "reading" ? 0.3 : 0.04))
      return `${this.pick(TEXTS)}. `.repeat(8 + this.int(22)).trim();
    if (this.chance(0.005)) return `${this.pick(TEXTS)}. `.repeat(120);
    const text = this.pick(TEXTS);
    return this.chance(0.7) ? text : this.reworded(text);
  }
  /** Much the same text. */
  reworded(text) {
    return this.pick([
      `${text}.`,
      text.toUpperCase(),
      text.toLowerCase(),
      ` ${text.replaceAll(" ", "  ")}\n`,
      `${text}!`,
      `${text} always`,
    ]);
  }
  topic() {
    return this.chance(0.93) ? this.pick(TOPICS) : this.pick(["Not Kebab", "a".repeat(65), "", SECRET]);
  }
  secrets() {
    return this.pick(SECRETS);
  }
  options(guarded = 0.06) {
    return {
      ...this.some(0.15, "secrets", () => this.secrets()),
      ...this.some(guarded, "guard", () => ({ after: this.chance(0.7) ? 0 : 1, ...this.pick(REFUSALS) })),
    };
  }
  write() {
    return {
      kind: this.pick(KINDS),
      text: this.text(),
      ...this.some(0.3, "why", () => this.pick(["", "It broke twice", `Because of ${SECRET}`, this.pick(TEXTS)])),
      ...this.some(0.5, "topic", () => this.topic()),
      ...this.some(0.6, "owner", () => (this.chance(0.7) ? "user" : "shared")),
      place: this.chance(0.95)
        ? this.pick([{ kind: "project", workspace: WORKSPACE }, { kind: "repo", repo: REPO }, { kind: "everywhere" }])
        : this.pick([
            { kind: "project", workspace: ELSEWHERE },
            { kind: "repo", repo: "github.com/o/other" },
            { kind: "project", workspace: "" },
          ]),
      ...this.some(0.5, "visibility", () => this.pick(["private", "shareable"])),
    };
  }
  note() {
    const { kind, text, why, topic } = this.write();
    return { kind, text, ...(why === undefined ? {} : { why }), ...(topic === undefined ? {} : { topic }) };
  }

  /** An entry that `wanted` holds for, mostly, with who may change it, mostly. */
  target(wanted) {
    const { entries, known } = this;
    const right = entries.filter(wanted);
    const entry =
      this.chance(0.88) && right.length ? this.pick(right) : entries.length ? this.pick(entries) : undefined;
    if (!entry || this.chance(0.05)) return { as: this.as(), id: `#${this.int(known.length + 1)}` };
    const theirs = entry.owner.kind === "user" && this.chance(0.9);
    const as = theirs ? (entry.owner.principal === RILEY ? "riley" : this.pick(["owner", "phone"])) : this.as();
    return { as, id: this.ref(entry.id) };
  }
  ref(id) {
    return `#${this.known.indexOf(id)}`;
  }

  /** The record that `run` left, mostly. */
  record(run) {
    if (this.chance(0.05)) return this.pick(Object.keys(RECORDS));
    return run.startsWith("run_riley") ? "riley" : run === "run_loopback" ? "loopback" : "owner";
  }
  /** Whose record it is, mostly. */
  ownerOf(record) {
    return this.chance(0.04) ? { person: "someone", principal: "someone" } : RECORDS[record];
  }
  settings() {
    return {
      pinKinds: this.chance(0.5) ? KINDS.filter((kind) => kind !== "person" && this.chance(0.6)) : [],
      pinConfirmations: this.pick([0, 0, 1, 1, 2]),
      pinReads: this.pick([0, 0, 1, 1, 2, 5]),
      fadeDays: this.pick([0, 0.5, 1, 7, 30, 90]),
    };
  }

  /** What the consolidator answers from `record`, for a run of `person`. */
  candidates(record, person) {
    const items = this.walk.input.records[record];
    const { principal } = RECORDS[record];
    const cite = (item) => ({
      event: item.id,
      kind: this.chance(0.97) ? item.kind : "request",
      ...this.some(0.2, "quote", () =>
        this.chance(0.9) && item.text ? [...item.text.trim()].slice(0, 9).join("") : "not said",
      ),
    });
    const once = (item) => items.filter(({ id }) => id === item.id).length === 1;
    const said = items.filter((item) => item.text.trim() && item.actor === principal && once(item));
    const bare = (text) => text.trim().toLowerCase().replace(/\.$/, "");
    const theirs = this.entries.filter(
      ({ status, owner, place }) =>
        status === "active" &&
        (owner.kind === "shared" || (owner.principal === person && place.kind !== "everywhere")) &&
        (place.kind !== "repo" || place.repo === REPO),
    );
    const note = () =>
      this.chance(0.92) && theirs.length ? this.ref(this.pick(theirs).id) : this.target(() => true).id;
    const one = () => {
      if (this.chance(0.03)) return this.pick([{}, null, { action: "add", text: "no kind" }]);
      const item = this.pick(this.chance(0.9) && said.length ? said : items);
      const same = said.filter((other) => bare(other.text) === bare(item.text));
      const cited = this.chance(0.85) && same.length ? same.slice(0, 4) : [item, ...(this.chance(0.2) ? [item] : [])];
      const citations = cited.map(cite);
      if (this.chance(0.3)) return { action: "confirm", entry: note(), citations };
      const { why, topic } = this.note();
      return {
        ...(this.chance(0.87) ? { action: "add" } : { action: this.pick(["update", "supersede"]), entry: note() }),
        kind: this.chance(0.93) ? this.pick(["preference", "convention", "lesson"]) : "person",
        text: this.chance(0.9) ? item.text || "Nothing" : this.text() || "Nothing",
        ...(why ? { why } : {}),
        ...(topic ? { topic } : {}),
        citations,
      };
    };
    return this.chance(0.02) ? "no list" : Array.from({ length: 1 + this.int(4) }, one);
  }
  /** A check no consolidator's answer passed: what it names may have changed since. */
  check(record) {
    const items = this.walk.input.records[record];
    const sources = () => [{ kind: "event", ref: this.pick(items).id, ...this.some(0.3, "quote", () => this.text()) }];
    const kept = Array.from({ length: 1 + this.int(4) }, (_, index) =>
      this.chance(0.4)
        ? { action: "confirm", index, entry: this.target(({ status }) => status === "active").id, sources: sources() }
        : {
            action: "update",
            index,
            ...this.note(),
            ...this.some(0.8, "entry", () => this.target(({ status }) => status !== "proposed").id),
            sources: sources(),
          },
    );
    return { kept, dropped: [] };
  }

  /** Something another process journals. */
  outsider() {
    const { id } = this.target(() => true);
    const origin = this.pick([
      { kind: "person", actor: RILEY },
      { kind: "agent", actor: "claude-code", runId: "run_1" },
      { kind: "policy", policy: "admission-v1", runId: "run_2" },
      { kind: "system" },
    ]);
    const active = this.target(({ status }) => status === "active").id;
    const proposed = this.target(({ status }) => status === "proposed").id;
    const added = () => {
      const { owner, ...write } = this.write();
      return {
        id: "$new",
        ...write,
        owner: owner === "user" ? { kind: "user", principal: this.pick([OWNER, RILEY, RILEY]) } : { kind: "shared" },
        sources: [{ kind: "run", ref: "run_1" }],
        trust: this.pick(["inferred", "stated", "confirmed"]),
        level: this.chance(0.8) ? "L1" : this.pick(["L2", "L3"]),
        status: this.pick(["proposed", "active", "active"]),
        visibility: write.visibility ?? "private",
        validFrom: "$now",
        supersedes: [],
        ...this.some(0.2, "copyOf", () => active),
        ...this.some(0.2, "replaces", () => active),
        copies: [],
        origin,
        createdAt: "$now",
        updatedAt: "$now",
      };
    };
    const [type, payload] = this.pick([
      ["memory.added", { entry: added() }],
      ["memory.added", { entry: added() }],
      ["memory.confirmed", { entryId: active }],
      ["memory.confirmed", { entryId: active }],
      ["memory.marked-stale", { entryId: active, reason: "its file changed" }],
      ["memory.activated", { entryId: proposed }],
      ["memory.superseded", { entryId: id, by: active }],
      ["memory.level-moved", { entryId: active, from: "L1", to: this.pick(["L2", "L3"]), reason: "moved" }],
      ["memory.held", { entryId: proposed, gate: "house-rules", failed: false }],
      ["memory.forgotten", { entryId: id }],
      ["memory.consolidated", { key: this.pick(this.keys), entries: [], confirmed: [active] }],
    ]);
    return { type, origin, payload, ...(this.walk.home && this.chance(0.15) ? { home: true } : {}) };
  }

  /** Something that goes wrong in a call that writes. */
  mishap() {
    if (this.chance(this.mood === "rough" ? 0.75 : 0.95)) return {};
    if (this.chance(0.35)) return { race: [this.outsider()] };
    return {
      faults: this.pick([
        { append: 0 },
        { append: 1, readAfter: true },
        { late: 0 },
        { late: 1 },
        { late: 0, readAfter: true },
        { read: true },
        { state: true },
        { purge: true },
        { usage: true },
        { forgetUsage: true },
        { home: true },
      ]),
    };
  }

  async next() {
    const { walk } = this;
    this.step++;
    this.known = walk.known;
    this.entries = Object.values(await walk.entries()).sort((a, b) => (a.id < b.id ? -1 : 1));
    if (walk.memory.closed && this.chance(this.mood === "rough" ? 0.3 : 0.8)) return { op: "open" };
    if (this.waiting && this.chance(0.8)) {
      const admit = this.waiting;
      this.waiting = undefined;
      return { op: "admit", ...admit, ...this.mishap() };
    }
    let choice = this.random() * this.total;
    for (const [weight, make] of this.table) {
      choice -= weight;
      if (choice < 0) return make();
    }
    return { op: "wait", ms: DAY };
  }

  /** Each call, and how often it is made. */
  calls = {
    add: [11, () => ({ op: "add", as: this.as(), write: this.write(), ...this.options(), ...this.mishap() })],
    supersede: [
      5,
      () => {
        const { as, id } = this.target(({ status }) => status !== "superseded");
        const old = this.entries.find((entry) => this.ref(entry.id) === id);
        const write = this.write();
        const moved = this.some(0.4, "place", () => ({ kind: "everywhere" }));
        const kept =
          old && this.chance(0.8) ? { owner: old.owner.kind, place: old.place } : { owner: "user", ...moved };
        return { op: "supersede", as, id, write: { ...write, ...kept }, ...this.options(), ...this.mishap() };
      },
    ],
    pin: [
      7,
      () => {
        const pin = this.chance(0.8);
        const long = (entry) => this.mood !== "reading" || entry.text.length > 200;
        const { as, id } = this.target((e) => e.status === "active" && (e.level === "L3") !== pin && (!pin || long(e)));
        const reason = this.some(0.4, "reason", () => (this.chance(0.9) ? `Said ${this.pick(TEXTS)}` : ""));
        return { op: "pin", to: pin ? "pin" : "unpin", as, id, ...reason, ...this.options(), ...this.mishap() };
      },
    ],
    forget: [3, () => ({ op: "forget", ...this.target(() => true), ...this.mishap() })],
    /** Perhaps for the second time. */
    again: [1.5, () => ({ op: "forget", as: this.person(), id: `#${this.int(this.known.length)}` })],
    /** A note that a proposal would replace. */
    replaced: [1, () => ({ op: "forget", ...this.target(({ id }) => this.entries.some((e) => e.replaces === id)) })],
    accept: [
      5,
      () => {
        const replaces = this.chance(0.4);
        return {
          op: "accept",
          ...this.target((entry) => entry.status === "proposed" && (!replaces || entry.replaces !== undefined)),
          ...this.some(0.4, "text", () => this.text()),
          ...this.options(),
          ...this.mishap(),
        };
      },
    ],
    reject: [2, () => ({ op: "reject", ...this.target(({ status }) => status === "proposed"), ...this.mishap() })],
    undo: [
      2,
      () => {
        const learned = (e) => e.status === "active" && e.trust === "inferred" && e.origin.kind === "agent";
        return { op: "undo", ...this.target(learned), ...this.mishap() };
      },
    ],
    declinePin: [
      2.5,
      () => ({ op: "declinePin", ...this.target((e) => e.status === "active" && e.level === "L1"), ...this.mishap() }),
    ],
    proposeFromRun: [
      4,
      () => {
        const call = { run: this.run(), place: this.place(), note: this.note() };
        return { op: "proposeFromRun", ...call, ...this.options(), ...this.mishap() };
      },
    ],
    proposeFromCoordinator: [
      4,
      () => {
        const from = { threadId: `thr_${this.int(3)}`, callId: `call_${this.step}` };
        if (this.chance(0.8)) this.proposed = [from];
        else this.proposed.push(from);
        const agent = this.some(0.7, "agentId", () => "coordinator");
        const call = { as: this.as(), from: { ...from, ...agent }, place: this.place(), note: this.note() };
        return { op: "proposeFromCoordinator", ...call, ...this.options(), ...this.mishap() };
      },
    ],
    coordinatorProposal: [2, () => ({ op: "coordinatorProposal", ...this.pick(this.proposed), ...this.mishap() })],
    consolidate: [
      10,
      () => {
        const run = this.run();
        const place = this.place();
        const record = this.record(run);
        const key = this.chance(0.93)
          ? `req_${this.step}:3:${this.int(1000)}`
          : this.pick([...this.keys, "", "k".repeat(257)]);
        this.keys.push(key);
        const consolidation = `run_c${this.chance(0.95) ? this.step : 0}`;
        const person = RECORDS[record].person;
        const asked = this.chance(0.85)
          ? { record, candidates: this.candidates(record, person) }
          : { check: this.check(record) };
        const method = this.chance(0.9) ? "auto" : "ask";
        const gate = this.some(0.45, "gate", () => this.verdicts());
        const guard = this.some(0.12, "guard", () => ({ after: this.int(3), ...this.pick(REFUSALS) }));
        this.admission = { place, record, owner: this.ownerOf(record), method, consolidation, ...gate, ...guard };
        return { op: "consolidate", run, place, ...asked, key, consolidation, ...this.options(), ...this.mishap() };
      },
    ],
    admit: [
      1.5,
      () => {
        const proposed = Array.from(
          { length: this.int(5) },
          () => this.target(({ status }) => status === "proposed").id,
        );
        const admission = this.admission ?? { place: HERE[0], record: "owner", owner: RECORDS.owner, method: "auto" };
        return { op: "admit", consolidation: "run_c0", ...admission, proposed, ...this.mishap() };
      },
    ],
    promote: [
      5,
      () => ({
        op: "promote",
        person: this.pick([OWNER, OWNER, RILEY]),
        settings: this.settings(),
        run: `run_c${this.chance(0.8) ? this.step : 0}`,
        ...this.some(0.08, "guard", () => ({ after: this.int(2), ...this.pick(REFUSALS) })),
        ...this.mishap(),
      }),
    ],
    pinSuggestions: [3, () => ({ op: "pinSuggestions", as: this.as(), settings: this.settings(), ...this.mishap() })],
    brief: [
      7,
      () => ({
        op: "brief",
        ...this.reader(),
        options: {
          ...this.some(0.4, "budgetTokens", () => this.pick([0, 90, 130, 200, 400, 3000])),
          ...this.some(0.8, "allowPrivate", () => this.chance(0.9)),
          ...this.some(this.mood === "reading" ? 0.35 : 0.1, "strict", () => this.chance(0.9)),
        },
        ...this.mishap(),
      }),
    ],
    search: [
      7,
      () => ({
        op: "search",
        ...this.reader(),
        options: {
          query: this.chance(0.9)
            ? Array.from({ length: 1 + this.int(4) }, () => this.pick(this.pick(TEXTS).split(" "))).join(" ")
            : this.pick(["", "?!", `"${"x".repeat(80)}"`, "tests ".repeat(90)]),
          ...this.some(0.8, "allowPrivate", () => this.chance(0.9)),
          ...this.some(0.3, "limit", () => this.pick([1, 2, 3, 20, 100, 0, -1])),
          ...this.some(0.15, "maxChars", () => this.pick([0, 150, 250, 400, 9000])),
        },
        ...this.mishap(),
      }),
    ],
    digest: [2, () => ({ op: "digest", as: this.as(), period: this.period(), ...this.mishap() })],
    list: [1, () => ({ op: "list", as: this.as() })],
    get: [2, () => ({ op: "get", ...this.target(() => true) })],
    entriesFor: [1, () => ({ op: "entriesFor", ...this.somebody(), ...this.mishap() })],
    countsFor: [1.5, () => ({ op: "countsFor", ...this.somebody(), ...this.mishap() })],
    forRun: [2, () => ({ op: "forRun", run: this.run(), place: this.place() })],
    personForRun: [2, () => ({ op: "personForRun", run: this.anyRun() })],
    personOf: [0.7, () => ({ op: "personOf", ...this.some(0.9, "as", () => this.pick(Object.keys(ACTORS))) })],
    consolidationReader: [2, () => ({ op: "consolidationReader", run: this.run(), place: this.place() })],
    consolidated: [1, () => ({ op: "consolidated", key: this.pick(this.keys) })],
    journal: [6, () => ({ op: "journal", events: [this.outsider()] })],
    /** A later piece of work confirmed a note. */
    confirm: [
      1.5,
      () => {
        const entryId = this.target(({ status, level }) => status === "active" && level === "L1").id;
        const origin = { kind: "agent", actor: "claude-code", runId: "run_1" };
        return { op: "journal", events: [{ type: "memory.confirmed", origin, payload: { entryId } }] };
      },
    ],
    wait: [7, () => ({ op: "wait", ms: this.pick([1, 60_000, 3_600_000, DAY, 8 * DAY, 40 * DAY]) })],
    counters: [0.5, () => (this.walk.home ? { op: "counters", damaged: this.chance(0.5) } : { op: "wait", ms: DAY })],
    close: [0.3, () => ({ op: "close" })],
    open: [0.3, () => ({ op: "open" })],
  };

  somebody() {
    return this.some(0.8, "person", () => this.pick([OWNER, RILEY]));
  }
  /** A run or an actor that reads, and where. */
  reader() {
    const by = this.chance(0.5) ? { run: this.run() } : { as: this.as() };
    return { ...by, place: this.chance(0.9) ? HERE[0] : this.place() };
  }
  period() {
    const at = (days) => new Date(this.walk.clock.time - days * DAY).toISOString();
    return {
      ...this.some(0.4, "since", () => this.pick([at(20), at(90), at(-1), "2026-01-05T11:00:00+02:00"])),
      ...this.some(0.3, "until", () => this.pick([at(1), at(0), at(5), "2026-02-01T00:00:00Z"])),
    };
  }
  verdicts() {
    const verdict = () => ({
      ...this.pick([
        { hold: false },
        { hold: false },
        { hold: false },
        { hold: true, gate: "house-rules", failed: false },
        { hold: true, gate: "house-rules", failed: true, failure: "HOOK_GATE_TIMEOUT" },
        { hold: true, gate: "", failed: false, failure: "" },
        { hold: true, gate: "g".repeat(70), failed: true, failure: "F".repeat(70) },
      ]),
      ...this.some(0.1, "meanwhile", () => [this.outsider()]),
      ...this.some(0.12, "person", () => ({ op: this.pick(["accept", "forget", "undo", "close"]), as: this.person() })),
    });
    return Array.from({ length: 1 + this.int(3) }, verdict);
  }

  /** After a consolidation: admit what it proposed next. */
  answered(call, { answer }) {
    if (call.op !== "consolidate" || !answer?.proposed.length) return;
    const extra = this.chance(0.1) ? [this.target(() => true).id] : [];
    this.waiting = { ...this.admission, proposed: [...answer.proposed.map((id) => this.ref(id)), ...extra] };
  }

  /** What everyone is told at the end. */
  last() {
    const readers = [
      ["run_owner", HERE[0]],
      ["run_riley", HERE[1]],
      ["run_bot", HERE[0]],
    ];
    const settings = { pinKinds: [], pinConfirmations: 1, pinReads: 1, fadeDays: 30 };
    const runs = [...Object.keys(RUNS), "run_missing", "run_deep_63", "run_deep_64"];
    return [
      ...(this.walk.memory.closed ? [{ op: "open" }] : []),
      ...["owner", "riley", "bot"].flatMap((as) => [
        { op: "list", as },
        { op: "digest", as, period: { since: new Date(START).toISOString() } },
        { op: "pinSuggestions", as, settings },
      ]),
      ...readers.flatMap(([run, place]) => [
        { op: "forRun", run, place },
        { op: "consolidationReader", run, place },
        { op: "brief", run, place, options: { allowPrivate: true } },
        {
          op: "search",
          run,
          place,
          options: { query: "tests pnpm commit files release", allowPrivate: true, limit: 20 },
        },
      ]),
      { op: "countsFor", person: OWNER },
      { op: "countsFor", person: RILEY },
      ...(this.walk.input.deep ? runs.map((run) => ({ op: "personForRun", run })) : []),
    ];
  }
}

/** What each person's runs left on the record: some of what they typed, twice. */
function records(caller) {
  const record = ([name, { person, principal }]) => {
    const items = [];
    const item = (kind, origin, text, actor) =>
      items.push({
        id: `evt_${name}_${items.length}`,
        kind,
        origin,
        at: new Date(START - DAY + items.length * 1000).toISOString(),
        ...(actor === undefined ? {} : { actor }),
        text,
      });
    item("request", caller.chance(0.8) ? "person" : "external", caller.pick(TEXTS), person);
    for (const text of TEXTS.filter(() => caller.chance(0.35))) {
      item("human.answered", "person", text, principal);
      if (caller.chance(0.9)) item("step.effect.reviewed", "person", caller.chance(0.8) ? `${text}.` : text, principal);
      if (caller.chance(0.1)) item("human.answered", "person", text, caller.pick(["adapter-bot", undefined]));
      if (caller.chance(0.05)) items.push({ ...items.at(-1) });
    }
    item("human.answered", "person", " ", principal);
    item("agent.memory.marked", "agent", caller.pick(TEXTS));
    item("step.failed", "system", "TIMEOUT: the tests took too long");
    return [name, items];
  };
  return Object.fromEntries(Object.entries(RECORDS).map(record));
}

/** A walk by hand, through what the made-up ones seldom meet. */
function tour() {
  const [place] = HERE;
  const shared = { kind: "convention", owner: "shared", place: { kind: "project", workspace: WORKSPACE } };
  const mine = { ...shared, kind: "lesson", owner: "user" };
  const kept = { ...mine, place: { kind: "everywhere" } };
  const long = (text) => `${text} `.repeat(32).trim();
  const typed = ["Keep reviews short", "Name the file", "Tests come first", "Say why"];
  const said = typed.flatMap((text, i) => [
    {
      id: `evt_${2 * i}`,
      kind: "human.answered",
      origin: "person",
      at: "2026-01-04T09:00:00.000Z",
      actor: OWNER,
      text,
    },
    {
      id: `evt_${2 * i + 1}`,
      kind: "human.answered",
      origin: "person",
      at: "2026-01-04T10:00:00.000Z",
      actor: OWNER,
      text,
    },
  ]);
  const cite = (...events) => events.map((event) => ({ event: `evt_${event}`, kind: "human.answered" }));
  const learn = (key, notes, more = {}) => ({
    op: "consolidate",
    run: "run_owner",
    place,
    record: "owner",
    candidates: notes.map((i) => ({
      action: "add",
      kind: "lesson",
      text: typed[i],
      citations: cite(2 * i, 2 * i + 1),
    })),
    key,
    consolidation: `run_${key}`,
    ...more,
  });
  const admit = (key, proposed, more = {}) => ({
    op: "admit",
    place,
    record: "owner",
    owner: RECORDS.owner,
    method: "auto",
    consolidation: `run_${key}`,
    proposed,
    ...more,
  });
  const settings = { pinKinds: ["convention", "lesson"], pinConfirmations: 0, pinReads: 0, fadeDays: 3650 };
  const promote = (key, more = {}) => ({ op: "promote", person: OWNER, settings, run: `run_${key}`, ...more });
  const brief = (options, by = { as: "owner" }) => ({ op: "brief", ...by, place, options });
  const digest = { op: "digest", as: "owner", period: {} };
  const held = { hold: true, gate: "house-rules", failed: false };
  const own = { op: "add", as: "owner" };
  const confirmed = (key) => ({
    type: "memory.consolidated",
    origin: { kind: "system" },
    payload: { key, entries: [], confirmed: [] },
  });
  const calls = [
    // A core over its budget: #0 and #1 are pinned, and no more fits.
    { ...own, write: { ...shared, text: long("Keep the staging database read only") } },
    { ...own, write: { ...shared, text: long("Release notes go under docs/releases") } },
    { op: "pin", to: "pin", as: "owner", id: "#0" },
    { op: "pin", to: "pin", as: "phone", id: "#1", reason: "both matter" },
    brief({ strict: true, allowPrivate: true }),
    brief({ strict: true, allowPrivate: true }, { run: "run_riley" }),
    brief({ allowPrivate: true }),
    brief({ allowPrivate: true, budgetTokens: 200 }),
    promote("p1", { guard: { after: 0, ...REFUSALS[0] } }),
    promote("p2", { faults: { append: 0 } }),
    promote("p3", { faults: { append: 0, readAfter: true } }),
    promote("p4", { faults: { late: 0 } }),
    brief({ strict: true, allowPrivate: true }),
    promote("p5", { faults: { usage: true } }),
    promote("p6", { faults: { read: true } }),
    // A replacement stays in the journal of the note it replaces.
    { ...own, write: { ...kept, text: "Everywhere: say why" } },
    { ...own, write: { ...mine, text: "Here: say why" } },
    { op: "supersede", as: "owner", id: "#2", write: { ...mine, text: "Here instead" } },
    { op: "supersede", as: "owner", id: "#3", write: { ...kept, text: "Everywhere instead" } },
    { op: "supersede", as: "owner", id: "#2", write: { ...kept, text: "Everywhere, still" } },
    { op: "supersede", as: "owner", id: "#2", write: { ...kept, text: "Everywhere, too late" } },
    // Admission that stops: its answer lost, its write refused, its hold not kept, its note taken.
    learn("k1", [0, 1, 2, 3]),
    admit("k1", ["#5", "#6"], { faults: { late: 0, readAfter: true } }),
    admit("k1", ["#6", "#7"], { faults: { late: 0 } }),
    admit("k1", ["#7", "#8"], { faults: { append: 0 } }),
    admit("k1", ["#7", "#8"], { gate: [held], faults: { append: 0 } }),
    admit("k1", ["#7", "#8"], { guard: { after: 0, ...REFUSALS[1] } }),
    admit("k1", ["#7", "#8"], { gate: [{ hold: false, person: { op: "accept", as: "owner" } }] }),
    admit("k1", ["#8"], { gate: [{ hold: false, person: { op: "forget", as: "phone" } }] }),
    digest,
    { op: "undo", as: "owner", id: "#5" },
    { op: "undo", as: "owner", id: "#7" },
    { op: "undo", as: "riley", id: "#6" },
    digest,
    learn("k2", [0, 3]),
    admit("k2", ["#9", "#10"], { gate: [held, { ...held, failed: true, failure: "HOOK_GATE_TIMEOUT" }] }),
    admit("k2", ["#9", "#10"]),
    digest,
    { ...digest, as: "riley" },
    { op: "accept", as: "owner", id: "#9" },
    // A consolidation that another process has written meanwhile, or that finds its note gone.
    learn("k3", [1], { race: [confirmed("k3")] }),
    learn("k3", [1]),
    learn("k4", [2], { faults: { late: 0 } }),
    learn("k4", [2]),
    { op: "consolidated", key: "k4" },
    learn("k5", [], {
      candidates: [
        { action: "update", entry: "#6", kind: "lesson", text: "Name the file, always", citations: cite(2) },
      ],
    }),
    { op: "forget", as: "owner", id: "#6", faults: { purge: true } },
    { op: "forget", as: "owner", id: "#6" },
    { op: "accept", as: "owner", id: "#11" },
    { op: "reject", as: "owner", id: "#11" },
    { op: "reject", as: "owner", id: "#11" },
    // Counters that cannot be read.
    { op: "search", as: "owner", place, options: { query: "say why everywhere", allowPrivate: true } },
    { op: "pinSuggestions", as: "owner", settings, faults: { read: true } },
    { op: "counters", damaged: true },
    { op: "countsFor", person: OWNER },
    { op: "countsFor", person: RILEY },
    { op: "pinSuggestions", as: "owner", settings },
    promote("p7"),
    brief({ allowPrivate: true }),
    { op: "declinePin", as: "owner", id: "#4" },
    { op: "counters", damaged: false },
    { op: "declinePin", as: "owner", id: "#4" },
    { op: "pinSuggestions", as: "owner", settings: { ...settings, pinKinds: [] } },
    // Closed, and opened again.
    { op: "open" },
    { op: "close" },
    { op: "list", as: "owner" },
    brief({}),
    { op: "consolidated", key: "k1" },
    { op: "entriesFor", person: OWNER },
    { op: "open" },
    { op: "list", as: "owner" },
  ];
  return { home: OWNER, repo: REPO, records: { owner: said }, calls };
}

const TOOLS = ["memory_search", "memory_mark", "memory_propose"];

/** Arguments an agent gives a tool: right ones mostly, and every way they can be wrong. */
function toolArguments(random, tool) {
  const pick = (items) => items[Math.floor(random() * items.length)];
  const long = (longest) => pick(["é", "🚀", "a"]).repeat(longest);
  const words = (longest) => (random() < 0.08 ? long(longest) : pick(["x", "Prefer pnpm", " padded ", "Nein, 🚀"]));
  const wrong = (longest) => pick(["", "   ", "\ufeff\n", "a".repeat(longest + 1), 7, null, ["a"]]);
  const text = (longest) => (random() < 0.85 ? words(longest) : wrong(longest));
  const args = {
    memory_search: () => ({
      query: text(500),
      ...(random() < 0.5 ? { limit: pick([1, 5, 20, 1, 5, 0, 21, 2.5, "3", null]) } : {}),
    }),
    memory_mark: () => ({ label: text(80), ...(random() < 0.5 ? { line: text(300) } : {}) }),
    memory_propose: () => ({
      kind: random() < 0.9 ? pick(KINDS) : pick(["fact", null, "Lesson"]),
      text: text(1000),
      ...(random() < 0.4 ? { why: text(500) } : {}),
      ...(random() < 0.4
        ? { topic: pick(["tests", "a-b-1", "a".repeat(64), "Not Kebab", "a--b", "a".repeat(65)]) }
        : {}),
    }),
  }[tool]();
  const odd = random();
  if (odd < 0.05) return { ...args, person: OWNER };
  if (odd < 0.1) return pick([null, "tests", [], {}]);
  return args;
}

export default {
  walk: {
    run: async (input) => {
      const walk = await Walk.open(input);
      try {
        const answers = [];
        for (const call of input.calls) answers.push(await walk.play(call));
        return walk.written({ answers, end: await walk.end() });
      } finally {
        await walk.close();
      }
    },
    async *cases({ walks = WALKS, steps = 70, seed = "" }) {
      const moods = Object.keys(MOODS);
      yield { name: "by hand", input: tour() };
      for (const i of walks) {
        const mood = moods[i % moods.length];
        const random = seeded(`${seed}${mood} ${i}`);
        const setup = {
          ...(i % 3 === 0 ? {} : { home: i % 6 === 5 ? RILEY : OWNER }),
          ...(i % 5 === 0 ? {} : { repo: REPO }),
          ...(i % 4 === 2 ? { deep: true } : {}),
        };
        const input = { ...setup, records: records(new Caller(random, {})), calls: [] };
        const walk = await Walk.open(input);
        const caller = new Caller(random, walk, mood);
        try {
          while (input.calls.length < steps) {
            const call = await caller.next();
            input.calls.push(call);
            caller.answered(call, await walk.play(call));
          }
          input.calls.push(...caller.last());
        } finally {
          await walk.close();
        }
        yield { name: `${mood} ${i}`, input };
      }
    },
  },

  /** A session's tools: each call's answer, and what its handler was given. */
  tools: {
    run: async ({ offered, timeoutMs, calls }) => {
      const given = [];
      let next;
      const handler =
        (keep) =>
        async (...args) => {
          const { does, commits } = next;
          given.push(keep(...args));
          if (commits) args.at(-1)();
          if (does === "throw") throw new Error("the store went away");
          return does;
        };
      const handlers = {
        search: handler((query, limit) => ({ query, limit: limit ?? null })),
        mark: handler((mark) => ({ mark })),
        propose: handler((note) => ({ note })),
      };
      const server = memoryToolsServer(
        Object.fromEntries(offered.map((name) => [name, handlers[name]])),
        timeoutMs === undefined ? {} : { timeoutMs },
      );
      const answers = [];
      for (const { tool, args, turnId, ended, ...how } of calls) {
        next = how;
        let committed = 0;
        const signal = ended ? AbortSignal.abort() : new AbortController().signal;
        const context = { ...(turnId === undefined ? {} : { turnId }), committing: () => void committed++ };
        const before = given.length;
        const answer = await server.call(tool, args, signal, context).then(
          (answer) => ({ answer }),
          (error) => ({ refused: refusal(error) }),
        );
        answers.push({ ...answer, given: given.slice(before), committed });
      }
      const { name, serverInfo, instructions, tools, timeoutMs: within } = server;
      return inOrder({ name, serverInfo, instructions, tools, timeoutMs: within, answers });
    },
    *cases({ random, count = 8, steps = 36 }) {
      const pick = (items) => items[Math.floor(random() * items.length)];
      for (let i = 0; i < count; i++) {
        // Every set of tools a session can be offered.
        const offered = ["search", "mark", "propose"].filter((_, bit) => (i & (1 << bit)) === 0);
        const calls = Array.from({ length: steps }, () => {
          const tool = random() < 0.97 ? pick(TOOLS) : "memory_forget";
          const does = {
            memory_search: ["$found", "$found", "$found", "$off", "throw"],
            memory_mark: ["recorded", "recorded", "recorded", "off", "throw"],
            memory_propose: [{ id: "mem_1" }, { id: "mem_2" }, { refused: "nobody" }, "off", "throw"],
          }[tool] ?? ["off"];
          const how = pick(does);
          return {
            tool,
            args: toolArguments(random, TOOLS.includes(tool) ? tool : "memory_mark"),
            ...(random() < 0.95 ? { turnId: `turn_${Math.floor(random() * 2)}` } : {}),
            ...(random() < 0.05 ? { ended: true } : {}),
            ...(how === "$off" ? {} : { does: how === "$found" ? { text: "- a note", entries: [], omitted: 0 } : how }),
            ...(tool === "memory_search" || random() < 0.2 ? {} : { commits: true }),
          };
        });
        yield { name: `session ${i + 1}`, input: { offered, ...(i % 4 === 1 ? { timeoutMs: 50 } : {}), calls } };
      }
    },
  },

  /** What a step's brief may cover, by the run's settings and the live ones. */
  scope: {
    run: ({ admitted, live }) =>
      inOrder(briefScope(WORKSPACE, admitted === undefined ? undefined : { memory: admitted }, live, 1500)),
    *cases({ random, count = 40 }) {
      const pick = (items) => items[Math.floor(random() * items.length)];
      const settings = () => ({
        ...(random() < 0.8
          ? { repo: pick(["git@github.com:O/R.git", "https://github.com/o/r", "https://example.com/o/r", "/srv/o/r"]) }
          : {}),
        ...(random() < 0.8 ? { privateEntries: random() < 0.7 } : {}),
        ...(random() < 0.8 ? { briefTokens: pick([0, 200, 1500, 4000]) } : {}),
        ...(random() < 0.8 ? { search: random() < 0.7 } : {}),
        ...(random() < 0.8 ? { marks: random() < 0.7 } : {}),
      });
      for (let i = 0; i < count; i++)
        yield {
          input: {
            ...(random() < 0.9 ? { admitted: settings() } : {}),
            ...(random() < 0.9 ? { live: settings() } : {}),
          },
        };
    },
  },
};
