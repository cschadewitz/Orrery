// `JournalPeerService` over made-up lists of calls: what each call answers or refuses with, what the
// listeners, the audit and the daemon's own checks were told meanwhile, and the journal it all leaves.
//
// A call names what earlier ones gave by their place in the list: `as: [2, 1]` is the participant that
// call 2 registered at generation 1, `claim: 7` the claim that call 7 made. -1 is an id nobody has.
import { JournalPeerService, withPeerWriteFence } from "@orrery/engine";
import { InMemoryMailboxJournal } from "@orrery/store";
import {
  claimablePeerDeliveries,
  keyedId,
  OrreryError,
  peerRunScopeId,
  resolvePeerLimits,
  sha256,
  sharedPeerGroups,
} from "@orrery/core";
import { seeded } from "../../tools/vectors/run.mjs";

const T0 = Date.parse("2026-12-10T00:00:00.000Z");
const NOBODY = { participantId: "ppt", messageId: "msg", claimId: "pcl", nextCursor: "m1" };

/** `setTimeout` for a time that only a walk moves. */
class Time {
  /** What has passed since the walk began, and how far the wall clock was set forward or back. */
  passed = 0;
  shifted = 0;
  timers = new Map();
  made = 0;

  now = () => T0 + this.passed + this.shifted;

  async during(work) {
    const real = [globalThis.setTimeout, globalThis.clearTimeout];
    globalThis.setTimeout = (run, ms) => {
      this.timers.set(++this.made, { at: this.passed + Math.max(0, ms), run });
      return this.made;
    };
    globalThis.clearTimeout = (id) => void this.timers.delete(id);
    try {
      return await work();
    } finally {
      [globalThis.setTimeout, globalThis.clearTimeout] = real;
    }
  }

  /** Let everything run that can, with the timers due by `until`. */
  async settle(until = this.passed) {
    for (;;) {
      await new Promise((resolve) => setImmediate(resolve));
      const due = [...this.timers].filter(([, { at }]) => at <= until);
      if (due.length === 0) break;
      const [id, { at, run }] = due.reduce((a, b) => (b[1].at < a[1].at ? b : a));
      this.passed = Math.max(this.passed, at);
      this.timers.delete(id);
      run();
    }
    this.passed = until;
  }
}

/**
 * The journal under the service, with the random half of every new message's and claim's id made from
 * the place it takes: both sides then sort and list them alike. The Rust test does the same.
 */
class NamedJournal {
  names = new Map();
  constructor(inner) {
    this.inner = inner;
    this.durable = inner.durable;
  }
  /** Fail as a journal that cannot be read. */
  broken = false;
  reach() {
    if (this.broken) throw new Error("the journal cannot be read");
  }
  async append(scopeId, decide, options) {
    this.reach();
    const name = (id, seq) => {
      const named = id.slice(0, 14) + keyedId("msg", scopeId, `${seq}`).slice(4, 20);
      this.names.set(id, named);
      return named;
    };
    const named = (state) => {
      const event = decide(state);
      if (event?.type === "message.admitted") {
        const messageId = name(event.envelope.messageId, state.nextSeq);
        return { ...event, envelope: { ...event.envelope, messageId } };
      }
      return event?.type === "message.claimed" ? { ...event, claimId: name(event.claimId, state.nextSeq) } : event;
    };
    return this.inner.append(scopeId, named, options);
  }
  read = (scopeId) => this.inner.read(scopeId);
  async state(scopeId) {
    this.reach();
    return this.inner.state(scopeId);
  }
  list = () => this.inner.list();
}

/** `value` with the ids the journal gave in place of the ones the service made. */
const renamed = (names, value) =>
  JSON.parse(JSON.stringify(value ?? null), (_, inner) =>
    typeof inner === "string" ? (names.get(inner) ?? inner) : inner,
  );

const MAPS = ["participants", "messages", "deliveries", "nextRecipientSeq", "idempotency"];
/**
 * Fields sorted by name, since their order says nothing; what is keyed by data as pairs, since its order
 * does; and long text as its length and digest.
 */
function canonical(value, key) {
  if (typeof value === "string")
    return value.length > 1_000 ? `${value.length} units, sha256 ${sha256(value).slice(0, 16)}` : value;
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map((item) => canonical(item));
  const entries = Object.entries(value);
  if (MAPS.includes(key)) return entries.map(([id, item]) => [id, canonical(item)]);
  const fields = entries.filter(([, item]) => item !== undefined).sort(([a], [b]) => (a < b ? -1 : 1));
  return Object.fromEntries(fields.map(([name, item]) => [name, canonical(item, name)]));
}

/** `value` with each peer id as its prefix and number, and the ids themselves once, in that order. */
function shortened(value) {
  const ids = new Map();
  const text = JSON.stringify(value).replace(/\b(?:psc|ppt|msg|pcl)_[0-9A-HJKMNP-TV-Z]{26}\b/g, (id) => {
    if (!ids.has(id)) ids.set(id, `${id.slice(0, 3)}:${ids.size}`);
    return ids.get(id);
  });
  return { ...JSON.parse(text), ids: [...ids.keys()] };
}

const text = (body) => (typeof body === "string" ? body : body.text.repeat(body.times));

/** One walk as it is played: the service, the world it asks, and what each call gave. */
class Play {
  time = new Time();
  journal = new NamedJournal(new InMemoryMailboxJournal({ now: () => T0, isoNow: () => new Date(T0).toISOString() }));
  steps = [];
  /** Calls to make with the next one, and the calls made since everything had settled. */
  batch = [];
  open = [];
  /**
   * What was told since then, and what earlier waits ended with. The order of these is not kept: it says
   * only how many promises each goes through.
   */
  told = [];
  answered = [];
  aborts = new Map();
  grants = {};
  lost = new Set();
  subscriptions = [];

  constructor(options) {
    this.options = options;
    this.limits = resolvePeerLimits(options.limits);
    this.start();
  }

  tell(...line) {
    this.told.push({ at: this.time.passed, line: JSON.stringify(canonical(line)) });
  }

  /**
   * What was told, each line with how often it came in a row. At one time presence comes last, since a
   * wait that ends tells it when its promises have gone through; `sorted`: at one time in any order.
   */
  lines(sorted) {
    const last = ({ line }) => Number(line.startsWith('["presence"'));
    const text = (a, b) => (a.line < b.line ? -1 : a.line > b.line ? 1 : 0);
    const told = this.told.splice(0).sort((a, b) => a.at - b.at || last(a) - last(b) || (sorted ? text(a, b) : 0));
    const lines = [];
    for (const { line } of told)
      if (lines.at(-1)?.[0] === line) lines.at(-1)[1]++;
      else lines.push([line, 1]);
    return lines.map(([line, times]) => [...JSON.parse(line), ...(times > 1 ? [times] : [])]);
  }

  /** A new process on the same journal: what the one before it holds in memory is its own. */
  start() {
    const told = (name) => (value) => this.tell(name, renamed(this.journal.names, value));
    this.service = new JournalPeerService({
      journal: this.journal,
      clock: this.time.now,
      limits: this.options.limits,
      presenceIntervalMs: this.options.presenceIntervalMs,
      backoffMs: this.options.backoffMs,
      audit: told("audit"),
      onLifecycle: told("lifecycle"),
      authorize: async (check) => {
        this.tell("asks", check);
        const says = this.grants[check.ownerPrincipalId];
        if (says === "forbidden") throw new OrreryError("PEER_FORBIDDEN", "the grant ended", { limit: "grant" });
        if (says === "broken") throw new Error("no such credential");
      },
      guard: (runId) => {
        this.tell("lease", runId);
        if (this.lost.has(runId)) throw new OrreryError("RUN_LEASED", "another process holds the run", { runId });
      },
      ...(this.options.presence
        ? {
            presence: async (participant, { waiting }) => {
              if (participant.label.startsWith("C")) throw new Error("no session");
              return waiting ? "listening" : participant.generation > 1 ? "busy" : "idle";
            },
          }
        : {}),
      redact: (_, body) => body.replaceAll("hunter2", "[redacted]"),
      ...(this.options.provenance
        ? {
            provenance: (participant) => ({
              workflowId: "wf",
              workflowVersion: `${participant.generation}`,
              configurationGeneration: participant.label,
            }),
          }
        : {}),
      ...(this.options.artifacts
        ? {
            artifactVisible: async ({ artifactId, runId }, viewer) => {
              if (artifactId === `breaks_${viewer.label}`) throw new Error("the artifact store is gone");
              return !artifactId.startsWith("hidden") && runId !== `not_${viewer.label}`;
            },
          }
        : {}),
    });
    this.service.onChange((change) => this.tell("changed", change));
    this.listen(this.options.presence);
  }

  listen(on) {
    for (const stop of this.subscriptions.splice(0)) stop();
    if (on) this.subscriptions.push(this.service.onPresenceChange((change) => this.tell("presence", change)));
  }

  of(call, field) {
    return this.steps[call]?.answer?.[field] ?? `${NOBODY[field]}_${"0".repeat(26)}`;
  }

  caller([call, generation, scopeId]) {
    const participantId = this.of(call, "participantId");
    return { scopeId: scopeId ?? this.of(call, "scopeId"), participantId, generation };
  }

  do(call, at) {
    const { service } = this;
    const caller = call.as && this.caller(call.as);
    const message = (from) => (typeof from === "number" ? this.of(from, "messageId") : from);
    const cursor = typeof call.cursor === "number" ? this.of(call.cursor, "nextCursor") : call.cursor;
    const page = {
      ...(cursor === undefined ? {} : { cursor }),
      ...(call.limit === undefined ? {} : { limit: call.limit }),
    };
    switch (call.do) {
      case "register": {
        const limits = call.limits && resolvePeerLimits(this.options.limits, call.limits);
        return service.register({ ...call.input, ...(limits ? { limits } : {}) });
      }
      case "advance": {
        const { scopeId, participantId } = this.caller(call.who);
        const { attempt, deliveryMode } = call;
        return service.advanceGeneration({ scopeId, participantId, attempt, deliveryMode });
      }
      case "close": {
        const { scopeId, participantId } = this.caller(call.who);
        return service.close({ scopeId, participantId, reason: call.reason });
      }
      case "discover":
        return service.discover(caller, page);
      case "send": {
        const { to, body, inReplyTo, threadId, ...input } = call.input;
        return service.send(caller, {
          ...input,
          to: to.map((from) => this.of(from, "participantId")),
          body: text(body),
          ...(inReplyTo === undefined ? {} : { inReplyTo: message(inReplyTo) }),
          ...(threadId === undefined ? {} : { threadId: message(threadId) }),
        });
      }
      case "claim":
        return service.claim(caller, call.options);
      case "confirm":
        return service.confirm(caller, this.of(call.claim, "claimId"));
      case "release":
        return service.release(caller, this.of(call.claim, "claimId"), call.options);
      case "unacknowledged":
        return service.unacknowledged(caller, call.options);
      case "acknowledge":
        return service.acknowledge(caller, call.messages.map(message));
      case "wait": {
        const abort = new AbortController();
        this.aborts.set(at, abort);
        if (call.aborted) abort.abort();
        return service.wait(caller, { timeoutMs: call.timeoutMs, signal: abort.signal });
      }
      case "abort":
        return this.aborts.get(call.wait)?.abort();
      case "participants":
        return service.participants(call.scopeId);
      case "messages": {
        const participantId = call.of === undefined ? undefined : this.of(call.of, "participantId");
        const { state } = call;
        return service.messages(call.scopeId, {
          ...page,
          ...(participantId ? { participantId } : {}),
          ...(state ? { state } : {}),
        });
      }
      case "message":
        return service.message(call.scopeId, message(call.message));
      case "cancel": {
        const { by } = call;
        const actor = by === undefined ? { kind: "sender", caller } : { kind: "operator", principalId: by };
        return service.cancel(call.scopeId, message(call.message), actor);
      }
      case "revoke-owner":
        return service.revokeOwner(call.owner);
      case "nudge":
        return service.nudge(call.scopeId);
      case "presence-changed":
        return service.presenceChanged(call.scopeId);
      case "sweep":
        return service.sweep(call.scopeId);
      // The world around the service.
      case "pass":
        return this.time.settle(this.time.passed + call.ms);
      case "set-clock":
        this.time.shifted += call.ms;
        return;
      case "grant":
        this.grants[call.owner] = call.says;
        return;
      case "lease":
        if (call.lost) this.lost.add(call.run);
        else this.lost.delete(call.run);
        return;
      case "break":
        this.journal.broken = call.on;
        return;
      case "listen":
        return this.listen(call.on);
      case "restart":
        return this.start();
      default:
        throw new TypeError(`no such call: ${call.do}`);
    }
  }

  /** Make one call, or keep it for the next one if they are made at once. Then let everything run. */
  async step(call) {
    this.batch.push([call, this.steps.length]);
    this.steps.push({});
    if (call.atOnce) return;
    const batch = this.batch.splice(0);
    await this.time.during(async () => {
      this.open = batch.map(([, at]) => at);
      const works = batch.map(([made, at]) => this.make(made, at));
      if (call.do === "pass") await works[0];
      await this.time.settle();
      this.open = [];
    });
    // Which of two equal calls came first says only how many promises each goes through.
    const gave = batch.map(([, at]) => canonical(this.steps[at]));
    if (gave.every((step) => Object.keys(step).length > 0)) {
      const sorted = gave.map((step) => JSON.stringify(step)).sort();
      batch.forEach(([, at], i) => (this.steps[at] = JSON.parse(sorted[i])));
    }
    const step = this.steps.at(-1);
    step.told = this.lines(batch.length > 1 || call.do === "pass");
    if (this.answered.length > 0) step.answered = this.answered.splice(0).sort((a, b) => a.call - b.call);
  }

  make(call, at) {
    const fence = () => {
      this.tell("fence", call.fence);
      if (call.fence === "shut") throw new OrreryError("PEER_FORBIDDEN", "the session's token was revoked");
    };
    const made = async () => this.do(call, at);
    const ended = (outcome) => {
      if (this.open.includes(at)) Object.assign(this.steps[at], outcome);
      else this.answered.push({ call: at, ...outcome });
    };
    return (call.fence ? withPeerWriteFence(fence, made) : made()).then(
      (answer) => ended({ answer: renamed(this.journal.names, answer) }),
      (error) => ended({ error: this.refusal(error) }),
    );
  }

  refusal(error) {
    if (!(error instanceof OrreryError)) return { message: error.message };
    const { code, message, details } = error;
    return renamed(this.journal.names, { code, message, details });
  }

  /** What the calls gave, once every wait has ended, and what every scope's journal holds. */
  async end() {
    await this.step({ do: "break", on: false });
    await this.step({ do: "pass", ms: 600_000 });
    const scopes = [];
    for (const scopeId of await this.journal.list()) {
      const events = await this.journal.read(scopeId);
      const { participants, messages, ...state } = await this.journal.state(scopeId);
      // The envelopes are in the events.
      const records = Object.entries(messages).map(([id, { envelope: _, ...record }]) => [id, record]);
      scopes.push({ scopeId, events, state: { ...state, participants, messages: Object.fromEntries(records) } });
    }
    return shortened(canonical({ steps: this.steps, scopes }));
  }
}

// ------------------------------------------------------------------------------------ making walks up

const TEAM = "run_TEAM";
const OTHER = "run_OTHER";
const DEFAULTS = {};
const TIGHT = {
  mailboxDepth: 3,
  sendsPerMinute: 4,
  maxFanOut: 2,
  maxBodyBytes: 60,
  maxArtifactRefs: 1,
  maxDeliveryAttempts: 2,
  claimTtlMs: 20_000,
  ttlMs: 90_000,
  maxBatchMessages: 2,
  maxBatchBytes: 50,
  idempotencyRetentionMs: 30_000,
  inboxWaitMaxMs: 40_000,
  maxMessagesPerScope: 9,
};
const MIDDLE = {
  ...TIGHT,
  mailboxDepth: 6,
  sendsPerMinute: 20,
  maxFanOut: 3,
  maxBodyBytes: 400,
  maxBatchMessages: 4,
  maxMessagesPerScope: 60,
};

const BODIES = [
  "short",
  "the password is hunter2",
  "hunter2 ".repeat(7).trim(),
  "é".repeat(20),
  "x".repeat(60),
  "cut \ud83d short",
  "two\nlines \u2028 🐋",
  "",
];
const MESSAGE_CURSORS = [
  "",
  "m1.",
  "m1.%%%",
  "zzz",
  "2",
  ...[
    "{}",
    "[1,2]",
    '["a"]',
    '["a","b","c"]',
    '["",""]',
    '["2026-12-10T00:00:05.000Z",""]',
    '["2026-12-10T00:00:05.000Z","msg_é~~~???"]',
    '\ufeff["a","b"]',
    ' [ "2027" , "a" ] ',
  ].flatMap((key) => [`m1.${Buffer.from(key).toString("base64url")}`, `m1.${Buffer.from(key).toString("base64")}`]),
  `m1.${Buffer.from([0x5b, 0x22, 0xff, 0x22, 0x2c, 0x22, 0xc3, 0x22, 0x5d]).toString("base64url")}`,
  ` m1.${Buffer.from('["",""]').toString("base64url")}`,
  `m1. ${Buffer.from('["",""]').toString("base64url")}\n`,
];
const DIRECTORY_CURSORS = [
  "",
  "0",
  "1",
  "01",
  "3",
  "-1",
  "+1",
  "1.0",
  "1e0",
  " 1",
  "1 ",
  "٣",
  "0x1",
  "50",
  "9007199254740991",
  "9007199254740992",
  "99999999999999999999",
  "m1.",
];

const STATES = ["pending", "claimed", "received", "acknowledged", "expired", "cancelled", "undeliverable", "failed"];
/** Calls to the world around the service, which no fence is about. */
const WORLD = ["pass", "set-clock", "grant", "lease", "break", "listen", "restart", "abort"];
/** Calls worth making twice at once. */
const RACES = [
  "register",
  "advance",
  "close",
  "send",
  "claim",
  "confirm",
  "release",
  "acknowledge",
  "cancel",
  "sweep",
  "wait",
];

/** Makes up the next call from how the walk stands, leaning towards ones that succeed. */
class Maker {
  calls = [];
  planned = [];
  /** By the id it gave: the call that did. */
  gave = new Map();
  sends = [];
  pages = [];
  people = [];

  constructor(random, options) {
    this.random = random;
    this.racing = this.chance(0.4) ? 0.12 : 0;
    this.play = new Play(options);
  }

  chance = (p) => this.random() < p;
  pick = (items) => items[Math.floor(this.random() * items.length)];
  maybe = (p, fields) => (this.chance(p) ? fields() : {});
  /** One of `[weight, value]`. */
  weighted(items) {
    let at = this.random() * items.reduce((sum, [weight]) => sum + weight, 0);
    return (items.find(([weight]) => (at -= weight) < 0) ?? items[0])[1];
  }

  async make(call) {
    this.calls.push(call);
    await this.play.step(call);
    if (call.atOnce) return;
    this.states = {};
    for (const run of [TEAM, OTHER]) this.states[run] = await this.play.journal.inner.state(peerRunScopeId(run));
    for (let at = this.noted ?? 0; at < this.calls.length; at++) this.note(this.calls[at], at);
    this.noted = this.calls.length;
  }

  note(call, at) {
    const { answer } = this.play.steps[at];
    if (!answer) return;
    if (call.do === "register" && !this.people.some((person) => person.id === answer.participantId))
      this.people.push({ at, id: answer.participantId, run: call.input.scope.rootRunId, label: answer.label });
    if (call.do === "send" && !answer.replayed) {
      this.gave.set(answer.messageId, at);
      this.sends.push(at);
    }
    if (call.do === "claim" && answer.claimId) this.gave.set(answer.claimId, at);
    if (answer.nextCursor) this.pages.push(at);
  }

  record = (person) => this.states[person.run].participants[person.id];
  open = () => this.people.filter((person) => this.record(person).state === "registered");
  all = (run) => Object.values(this.states[run].messages);
  claimable = (person) => claimablePeerDeliveries(this.states[person.run], person.id, this.play.time.now()).length > 0;
  received = (person) => this.all(person.run).filter((m) => m.deliveries[person.id]?.state === "received");
  pulls = (person) => this.record(person).deliveryMode === "pull";
  /** The open claims: whose each is, and the call that made it. */
  held = () =>
    this.people.flatMap((person) =>
      this.all(person.run).flatMap((m) => {
        const { claim } = m.deliveries[person.id] ?? {};
        return claim ? [{ person, claim: this.gave.get(claim.claimId) ?? -1 }] : [];
      }),
    );

  /** Someone to call as: of the current generation, as a rule. */
  as(person) {
    const odd = this.random();
    if (!person || odd < 0.01) return [-1, 1, peerRunScopeId(this.pick([TEAM, OTHER, "run_NOWHERE"]))];
    const { generation } = this.record(person);
    if (odd < 0.03) return [person.at, generation + this.pick([-1, 1])];
    return odd < 0.035 ? [person.at, generation, peerRunScopeId(OTHER)] : [person.at, generation];
  }

  anyone(fit = () => true) {
    const open = this.open();
    const all = open.length > 0 && this.chance(0.97) ? open : this.people;
    const fitting = all.filter(fit);
    return this.pick(fitting.length > 0 && this.chance(0.96) ? fitting : all);
  }

  involving = ({ run, id }) =>
    this.all(run).filter((m) => m.envelope.sender.participantId === id || Object.hasOwn(m.deliveries, id));
  /** A message `person` sent or was sent, as a rule. */
  sent(person) {
    if (this.sends.length === 0 || this.chance(0.03)) return -1;
    const involved = person ? this.involving(person) : [];
    if (involved.length === 0 || this.chance(0.07)) return this.pick(this.sends);
    return this.gave.get(this.pick(involved).envelope.messageId) ?? -1;
  }

  next() {
    if (this.planned.length > 0) return this.planned.shift();
    const open = this.open();
    const [claimable, held] = [open.some(this.claimable), this.held().length > 0];
    const what = this.weighted([
      [open.length < 5 ? 45 : 4, "register"],
      [3, "advance"],
      [2, "close"],
      [5, "discover"],
      [28, "send"],
      [claimable ? 20 : 2, "claim"],
      [held ? 14 : 0.7, "confirm"],
      [held ? 6 : 0.3, "release"],
      [open.some(this.pulls) ? 5 : 0.4, "unacknowledged"],
      [open.some((p) => this.received(p).length > 0) ? 9 : 1, "acknowledge"],
      [7, "wait"],
      [this.play.aborts.size > 0 ? 1.5 : 0, "abort"],
      [1.5, "participants"],
      [6, "messages"],
      [2, "message"],
      [5, "cancel"],
      [0.5, "revoke-owner"],
      [1.5, "nudge"],
      [2.5, "presence-changed"],
      [2.5, "sweep"],
      [9, "pass"],
      [1.2, "set-clock"],
      [0.9, "grant"],
      [1.3, "lease"],
      [0.4, "break"],
      [0.6, "listen"],
      [0.6, "restart"],
    ]);
    const fence = () => ({ fence: this.pick(["open", "shut"]) });
    const made = this.people.length === 0 ? "register" : what;
    const call = { do: made, ...this[made](), ...(WORLD.includes(made) ? {} : this.maybe(0.05, fence)) };
    if (!RACES.includes(made) || this.planned.length > 0 || !this.chance(this.racing)) return call;
    this.planned.push(call);
    return { ...call, atOnce: true };
  }

  scopeId = () =>
    this.weighted([
      [90, peerRunScopeId(TEAM)],
      [8, peerRunScopeId(OTHER)],
      [1, peerRunScopeId("run_NOWHERE")],
      [1, "psc_lower"],
    ]);
  scope = () => ({ scopeId: this.scopeId() });

  register() {
    if (this.people.length > 0 && this.chance(this.open().length < 5 ? 0.08 : 0.5)) return this.registerAgain();
    const run = this.chance(0.93) ? TEAM : OTHER;
    const label = `${this.pick(["A", "B", "C", "D"])}${this.people.length}`;
    const owner = this.pick(["ann", "ann", "bob"]);
    const input = {
      scope: { kind: "run", scopeId: peerRunScopeId(run), rootRunId: run },
      binding: {
        kind: "step",
        runId: this.chance(0.8) ? run : `${run}_CHILD`,
        delegationId: `step_${label}`,
        nodeId: `node-${label.slice(0, 1).toLowerCase()}`,
        ...this.maybe(0.1, () => ({ branchKey: "b1" })),
      },
      groups: this.weighted([
        [8, ["team"]],
        [3, ["team", "ops"]],
        [2, ["ops", "team"]],
        [1.5, ["ops"]],
      ]),
      ...this.maybe(0.4, () => ({ role: this.pick(["critic", "builder", ""]) })),
      label,
      ownerPrincipalId: owner,
      attempt: {
        stepRunId: `step_${label}`,
        ...this.maybe(0.2, () => ({ sessionId: "sess_0", agentId: "a", hostId: "h", workspaceId: "ws" })),
      },
      can: this.weighted([
        [14, ["discover", "send", "receive"]],
        [1, ["receive"]],
        [1, ["send", "receive"]],
        [1, ["discover", "send"]],
      ]),
      deliveryMode: this.weighted([
        [16, "tools"],
        [2, "checkpoint"],
        [0.7, "none"],
      ]),
      steer: this.chance(0.4),
      inboxTurns: this.pick([0, 1, 2, 3]),
      ...this.maybe(0.3, () => ({
        maxParticipants: this.pick([{ team: 3 }, { team: 8, ops: 1 }, { ops: 2, other: 0 }]),
      })),
    };
    if (this.states?.[run].scope && this.chance(0.22)) {
      const threadId = this.pick(["thr_1", "thr_2", "thr_3"]);
      input.binding = { kind: "principal", principalId: owner, threadId };
      input.attempt = { stepRunId: threadId };
      input.deliveryMode = "pull";
    } else if (this.chance(0.08))
      input.bridged = { workspaceId: "ws_far", remoteParticipantId: keyedId("ppt", "far", label) };
    if (this.chance(0.16)) Object.assign(input, this.pick(this.wrong(input)));
    const limits = this.weighted([
      [8, undefined],
      [1, { maxFanOut: 1, maxBatchMessages: 1 }],
      [1, { sendsPerMinute: 2, mailboxDepth: 1_000, inboxWaitMaxMs: 7_000 }],
      [1, { maxDeliveryAttempts: 1, claimTtlMs: 3_000 }],
    ]);
    return { input, ...(limits ? { limits } : {}) };
  }

  /** What is wrong with a registration that is refused. */
  wrong({ scope, ownerPrincipalId: owner }) {
    const nowhere = peerRunScopeId("run_NOWHERE");
    const pull = { deliveryMode: "pull" };
    return [
      { scope: { kind: "workspace", scopeId: scope.scopeId, workspaceId: "ws" } },
      { scope: { ...scope, scopeId: nowhere } },
      {
        scope: { ...scope, scopeId: nowhere, rootRunId: "run_NOWHERE" },
        binding: { kind: "principal", principalId: owner, threadId: "thr_1" },
        ...pull,
      },
      { binding: { kind: "principal", principalId: owner }, ...pull },
      { binding: { kind: "principal", principalId: "eve", threadId: "thr_9" }, ...pull },
      { binding: { kind: "principal", principalId: owner, threadId: "thr_9" }, deliveryMode: "tools" },
      {
        binding: { kind: "step", runId: TEAM, delegationId: "step_X", nodeId: "x" },
        ...pull,
      },
      { groups: ["team", "team"] },
      { groups: ["Team", "", "a--b"] },
      { groups: [] },
      { groups: [..."abcdefghi"] },
      { label: "" },
      { label: "🐋".repeat(121) },
      { role: "r".repeat(65) },
      { can: [] },
      { inboxTurns: 4 },
      { attempt: { stepRunId: "" } },
      { bridged: { workspaceId: "", remoteParticipantId: "ppt_far" } },
    ];
  }

  /** The registration of someone who is there, or one that says something else of them. */
  registerAgain() {
    const { fence: _, atOnce: __, ...before } = this.calls[this.pick(this.people).at];
    const { input } = before;
    const { binding } = input;
    const other = this.weighted([
      [6, {}],
      [3, { attempt: { stepRunId: "step_again", sessionId: "sess_1" } }],
      [1, { label: `${input.label}!` }],
      [1, { groups: ["ops", "team"] }],
      [1, { can: ["send", "discover", "receive"] }],
      [1, { role: input.role ? "" : "critic" }],
      [1, { steer: !input.steer }],
      [1, { inboxTurns: (input.inboxTurns + 1) % 4 }],
      [1, binding.kind === "step" ? { binding: { ...binding, nodeId: "moved" }, ownerPrincipalId: "eve" } : {}],
      [1, binding.kind === "step" ? { deliveryMode: "checkpoint" } : {}],
    ]);
    return { ...before, input: { ...input, ...other } };
  }

  advance() {
    const person = this.anyone();
    const attempt = this.weighted([
      [12, { stepRunId: `step_${this.calls.length}` }],
      [6, { stepRunId: `step_${this.calls.length}`, sessionId: "sess_2" }],
      [1, { stepRunId: "", hostId: "" }],
    ]);
    const deliveryMode = this.pick(["tools", "tools", "checkpoint", "none", "pull"]);
    return {
      who: this.as(person),
      attempt,
      deliveryMode: this.chance(0.75) ? this.record(person).deliveryMode : deliveryMode,
    };
  }

  close = () => ({
    who: this.as(this.anyone()),
    reason: this.pick(["step-completed", "step-failed", "cancelled", "run-ended", "revoked"]),
  });

  discover() {
    const cursor = this.weighted([
      [10, undefined],
      [6, this.pages.findLast((at) => this.calls[at].do === "discover")],
      [2, this.pick(DIRECTORY_CURSORS)],
    ]);
    return {
      as: this.as(this.anyone((person) => this.record(person).can.includes("discover"))),
      ...(cursor === undefined ? {} : { cursor }),
      ...this.maybe(0.6, () => ({ limit: this.pick([1, 1, 2, 3, 100, 101]) })),
    };
  }

  send() {
    const person = this.anyone((p) => {
      const { can, deliveryMode } = this.record(p);
      return can.includes("send") && deliveryMode !== "checkpoint" && this.receivers(p).length > 0;
    });
    const as = this.as(person);
    const mine = this.sends.filter((at) => this.calls[at].as[0] === person.at);
    if (mine.length > 0 && this.chance(0.13)) {
      // The same call again, or its key for something else.
      const { input } = this.calls[this.pick(mine)];
      const to = this.chance(0.5) ? input.to : [...input.to].reverse();
      const other = this.pick([
        { body: "another" },
        { kind: "status" },
        { priority: "high" },
        { threadId: this.pick(mine) },
      ]);
      return { as, input: { ...input, to, ...(this.chance(0.65) ? {} : other) } };
    }
    const to = [];
    const receivers = this.receivers(person);
    const many = [
      [70, 1],
      [22, 2],
      [6, 3],
      [1, 0],
      [1, 5],
    ];
    for (let n = this.weighted(many); n > 0; n--) {
      const other = this.pick(receivers.length > 0 && this.chance(0.96) ? receivers : this.people);
      const at = this.chance(0.01) ? -1 : other.at;
      if (!to.includes(at) || this.chance(0.05)) to.push(at);
    }
    const body = this.weighted([
      [60, this.pick(BODIES)],
      [2, { text: "\u0001", times: 12_000 }],
      [1, { text: "y", times: 17_000 }],
      [15, `message ${this.calls.length}`],
    ]);
    const known = this.involving(person).length > 0;
    const reference = () => (this.chance(0.95) ? this.sent(person) : "");
    const idempotencyKey = this.weighted([
      [60, `key ${this.calls.length}`],
      [2, this.pick(["__proto__", "constructor", "17", "k", "k"])],
      [0.6, this.pick(["", "k".repeat(201), "🐋".repeat(200)])],
    ]);
    const input = {
      to,
      body,
      ...this.maybe(0.3, () => ({ kind: this.pick(["note", "question", "answer", "status"]) })),
      ...this.maybe(0.3, () => ({ priority: this.pick(["normal", "high", "high"]) })),
      ...this.maybe(0.35, () => ({ intent: this.pick(["inbox", "steer", "steer"]) })),
      ...this.maybe(known ? 0.25 : 0.01, () => ({ inReplyTo: reference() })),
      ...this.maybe(known ? 0.12 : 0.01, () => ({ threadId: reference() })),
      ...this.maybe(this.play.options.artifacts ? 0.25 : 0.04, () => ({ artifactRefs: this.artifacts() })),
      idempotencyKey,
    };
    return { as, input };
  }

  receivers = (person) =>
    this.open().filter((other) => {
      const { can, deliveryMode } = this.record(other);
      const near = other !== person && other.run === person.run;
      const shared = near && sharedPeerGroups(this.record(person), this.record(other)).length > 0;
      return shared && can.includes("receive") && deliveryMode !== "none";
    });

  artifacts() {
    const refs = [];
    do {
      const artifactId = this.weighted([
        [9, "art_1"],
        [1, "hidden_1"],
        [1, `breaks_${this.pick(this.people).label}`],
        [0.3, ""],
      ]);
      const runId = () => this.pick([TEAM, `not_${this.pick(this.people).label}`]);
      refs.push({ artifactId, ...this.maybe(0.4, () => ({ runId: runId() })) });
    } while (this.chance(0.15));
    return refs;
  }

  bounds = () => ({
    ...this.maybe(0.35, () => ({ maxMessages: this.pick([1, 1, 2, 3, 64, 0]) })),
    ...this.maybe(0.25, () => ({ maxBytes: this.pick([1, 30, 100, 1_000_000, 0]) })),
  });

  claim() {
    const person = this.anyone(this.claimable);
    const { deliveryMode, steer } = this.record(person);
    const tools = ["tools", "tools", "tools", "checkpoint", ...(steer ? ["steer", "steer"] : [])];
    const right = { tools: this.pick(tools), pull: "tools", checkpoint: "checkpoint", none: "checkpoint" }[
      deliveryMode
    ];
    const via = this.chance(0.93) ? right : this.pick(["tools", "checkpoint", "steer"]);
    return { as: this.as(person), options: { via, ...this.bounds() } };
  }

  /** An open claim of someone's, as a rule. */
  ofClaim() {
    const held = this.held();
    if (held.length > 0 && this.chance(0.94)) {
      const { person, claim } = this.pick(held);
      return { as: this.as(this.chance(0.97) ? person : this.anyone()), claim };
    }
    const claims = this.calls.flatMap((call, at) => (call.do === "claim" ? [at] : []));
    return { as: this.as(this.anyone()), claim: claims.length > 0 ? this.pick(claims) : -1 };
  }
  confirm = () => this.ofClaim();
  release = () => ({
    ...this.ofClaim(),
    options: { mayHaveReached: this.chance(0.4), ...this.maybe(0.4, () => ({ unused: this.chance(0.7) })) },
  });

  unacknowledged = () => ({
    as: this.as(this.anyone(this.pulls)),
    ...this.maybe(0.8, () => ({ options: this.bounds() })),
  });

  acknowledge() {
    const person = this.anyone((p) => this.received(p).length > 0);
    const messages = this.received(person)
      .filter(() => this.chance(0.8))
      .map((m) => this.gave.get(m.envelope.messageId) ?? -1);
    while (messages.length === 0 || this.chance(0.25)) messages.push(this.sent(person));
    return { as: this.as(person), messages };
  }

  wait() {
    const idle = this.anyone((person) => !this.claimable(person));
    return {
      as: this.as(this.chance(0.85) ? idle : this.anyone()),
      timeoutMs: this.pick([0, -5, 1, 997, 5_003, 30_011, 30_011, 120_011, 10_000_000]),
      ...this.maybe(0.04, () => ({ aborted: true })),
    };
  }
  abort = () => ({ wait: this.pick([...this.play.aborts.keys()]) });

  participants = this.scope;

  messages() {
    const last = this.pages.findLast((at) => this.calls[at].do === "messages");
    if (last !== undefined && this.chance(0.5)) return { ...this.calls[last], cursor: last };
    return {
      ...this.scope(),
      ...this.maybe(0.4, () => ({ of: this.chance(0.95) ? this.pick(this.people).at : -1 })),
      ...this.maybe(0.4, () => ({ state: this.pick(STATES) })),
      ...this.maybe(0.2, () => ({ cursor: this.pick(MESSAGE_CURSORS) })),
      ...this.maybe(0.8, () => ({ limit: this.pick([1, 1, 2, 2, 3, 200, 201]) })),
    };
  }
  message = () => ({ ...this.scope(), message: this.sent() });

  cancel() {
    const live = this.sends.filter((at) => {
      const { deliveries } = this.states[TEAM].messages[this.play.steps[at].answer.messageId] ?? { deliveries: {} };
      return Object.values(deliveries).some(({ state }) => state === "pending" || state === "claimed");
    });
    const message = live.length > 0 && this.chance(0.75) ? this.pick(live) : this.sent();
    const sender = this.people.find((person) => person.at === this.calls[message]?.as[0]);
    const actor = this.chance(0.6)
      ? { as: this.as(this.chance(0.85) ? sender : this.anyone()) }
      : { by: this.chance(0.95) ? "operator" : "" };
    return { ...this.scope(), message, ...actor };
  }

  "revoke-owner" = () => ({ owner: this.pick(["bob", "bob", "ann", "eve"]) });
  nudge = this.scope;
  "presence-changed" = this.scope;
  sweep = this.scope;
  pass = () => ({
    ms: this.weighted([
      [30, this.pick([1, 7, 250, 500, 1_000, 2_000, 5_000, 20_000, 20_001, 31_000, 61_000, 90_000])],
      [1, 3_600_000],
      [1, 90_000_000],
    ]),
  });
  "set-clock" = () => ({ ms: this.pick([-1, -2_000, -60_000, 2_000, 30_000]) });

  /** An owner's grant goes, someone it is for is told so, and it comes back. */
  grant() {
    const owner = this.pick(["ann", "bob"]);
    const as = this.as(this.anyone((person) => this.record(person).ownerPrincipalId === owner));
    const asks = [
      { do: "claim", as, options: { via: "tools" } },
      { do: "discover", as },
      { do: "register", ...this.register() },
    ];
    const run = this.chance(0.3) ? TEAM : undefined;
    if (run) this.planned.push({ do: "lease", run, lost: true });
    this.planned.push(this.pick(asks));
    if (run) this.planned.push({ do: "lease", run, lost: false });
    this.planned.push({ do: "grant", owner, says: "yes" });
    return { owner, says: this.pick(["forbidden", "broken"]) };
  }

  /** Another process takes a run, some calls write for it, and it comes back. */
  lease() {
    const run = this.pick([TEAM, TEAM, `${TEAM}_CHILD`]);
    do {
      const what = this.pick([
        "send",
        "claim",
        "confirm",
        "advance",
        "close",
        "register",
        "acknowledge",
        "sweep",
        "cancel",
      ]);
      this.planned.push({ do: what, ...this[what]() });
    } while (this.chance(0.5));
    this.planned.push({ do: "lease", run, lost: false });
    return { run, lost: true };
  }
  /** The journal cannot be read for a while. */
  break() {
    do {
      const what = this.pick([
        ...RACES,
        "discover",
        "messages",
        "message",
        "participants",
        "presence-changed",
        "nudge",
      ]);
      this.planned.push({ do: what, ...this[what]() });
    } while (this.chance(0.5));
    this.planned.push({ do: "break", on: false });
    return { on: true };
  }
  listen = () => ({ on: this.chance(0.6) });
  restart = () => ({});
}

/** A walk of `length` calls and what it was played with. */
export async function walk(random, length) {
  const pick = (items) => items[Math.floor(random() * items.length)];
  const options = {
    ...(random() < 0.9 ? { limits: pick([TIGHT, TIGHT, MIDDLE, MIDDLE, MIDDLE, DEFAULTS]) } : {}),
    ...(random() < 0.3 ? { backoffMs: pick([0, 250]) } : {}),
    ...(random() < 0.3 ? { presenceIntervalMs: pick([3, 97]) } : {}),
    presence: random() < 0.8,
    provenance: random() < 0.5,
    artifacts: random() < 0.8,
  };
  const maker = new Maker(random, options);
  while (maker.calls.length < length) await maker.make(maker.next());
  return { options, calls: maker.calls };
}

export async function play({ options, calls }) {
  const played = new Play(options);
  for (const call of calls) await played.step(call);
  return played.end();
}

/** Of the first 400 walks: some in which, between them, every refusal comes up. */
const PICKED = [0, 34, 37, 77, 80, 130, 136, 195, 214, 263, 264, 266, 279, 296, 317, 331, 340, 343, 353, 384, 386, 391];

export default {
  walk: {
    run: play,
    async *cases() {
      for (const at of PICKED) yield { name: `walk ${at}`, input: await walk(seeded(`peers walk ${at}`), 60) };
    },
  },
};
