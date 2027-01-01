// The view service and what stands around it, each over made-up lists of calls: whose view a caller sees, what
// one who may not is told, who hears of a change, and what the journal holds in the end.
//
// Then the same for the reads of peers and for project memory: the guard, the model and the real service.
//
// A call names an earlier answer by its place: "<3>" is the view that call 3 answered, "<3.feedback>" its comment.
//
// To look for differences, record many more cases for a while and do not commit them:
//
//   MORE_CASES=20 node --import tsx rust/tools/vectors.mjs record ui/service
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { OrreryError, keyedId, peerRunScopeId, uiSpecDigest } from "../../../packages/core/src/index.js";
import { JournalPeerService, MemoryService } from "../../../packages/engine/src/index.js";
import {
  AgentsListParamsSchema,
  InputsListParamsSchema,
  RunsListParamsSchema,
} from "../../../packages/protocol/src/index.js";
import {
  InMemoryMailboxJournal,
  InMemoryUiViewJournal,
  memoryStores,
  openUserMemoryHome,
} from "../../../packages/store/src/index.js";
import { Authorizer, CredentialStore, OwnershipStore, bindPrincipal } from "../../../packages/daemon/src/auth/index.js";
import { authInvalid } from "../../../packages/daemon/src/auth/errors.js";
import { memoryModel } from "../../../packages/daemon/src/memory-model.js";
import { memoryPeople } from "../../../packages/daemon/src/memory-people.js";
import { methodsFor } from "../../../packages/daemon/src/methods.js";
import { peersModel } from "../../../packages/daemon/src/peers-model.js";
import { principalPeersModel } from "../../../packages/daemon/src/peers-principal.js";
import { dispatch } from "../../../packages/daemon/src/server.js";
import { uiDataAccess } from "../../../packages/daemon/src/ui/data/access.js";
import { uiDataMethods } from "../../../packages/daemon/src/ui/data/method.js";
import { UiDataRateLimiter } from "../../../packages/daemon/src/ui/data/rate-limit.js";
import { uiCatalogMethods } from "../../../packages/daemon/src/ui/catalog-methods.js";
import { uiFeedbackMethods } from "../../../packages/daemon/src/ui/feedback.js";
import { uiViewMethods } from "../../../packages/daemon/src/ui/view-methods.js";
import { UiViewService } from "../../../packages/daemon/src/ui/view-service.js";

const times = (count) => count * Number(process.env.MORE_CASES ?? 1);
const T0 = Date.parse("2026-12-20T09:00:00.000Z");
const [SECOND, MINUTE, HOUR, DAY] = [1000, 60_000, 3_600_000, 86_400_000];
const never = (prefix) => `${prefix}_${"0".repeat(25)}Z`;
const NEVER = {
  view: never("view"),
  feedback: never("vev"),
  peer: never("ppt"),
  message: never("msg"),
  claim: never("pcl"),
  cursor: "m1",
  entry: never("mem"),
};
/** What an answer holds of each of them. */
const HELD = {
  view: ({ view, viewId }) => view?.id ?? viewId,
  feedback: ({ feedback }) => feedback?.id,
  peer: ({ participant, participantId }) => participant?.participantId ?? participantId,
  message: ({ messageId }) => messageId,
  claim: ({ claimId }) => claimId,
  cursor: ({ nextCursor }) => nextCursor,
  entry: ({ entry }) => entry?.id,
};

const failure = (error) =>
  error instanceof OrreryError
    ? { code: error.code, message: error.message, ...(error.details ? { details: error.details } : {}) }
    : { message: error.message };
const thrown = ({ code, message, details }) => (code ? new OrreryError(code, message, details) : new Error(message));

/** `value` with what its texts stand for: an id some call answered, the number of the turn, a long text. */
function resolved(value, answers, turn) {
  if (Array.isArray(value)) return value.map((item) => resolved(item, answers, turn));
  if (value !== null && typeof value === "object")
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, resolved(item, answers, turn)]));
  if (typeof value !== "string" || !value.includes("<")) return value;
  const [, at, kind = "view"] = /^<(\d+)(?:\.(\w+))?>$/.exec(value) ?? [];
  if (at) return HELD[kind](answers[at]?.result ?? {}) ?? NEVER[kind];
  const made = /^<(x|deep|notes|turn)([*+])(\d+)>$/.exec(value);
  if (!made) return value.replaceAll("<turn>", turn);
  const count = Number(made[3]);
  if (made[1] === "x") return "x".repeat(count);
  if (made[1] === "turn") return turn + count;
  if (made[1] === "notes")
    return Array.from({ length: count }, (_, i) => ({ id: `m${i}`, kind: "section", title: "A", children: [] }));
  let nested = [];
  for (let i = 1; i < count; i++) nested = [nested];
  return nested;
}

/**
 * `value` with each made-up id by its time and its number in order of appearance, for its end is random. A page's
 * cursor is told as what it holds, for it holds an id.
 */
function numbered(value) {
  const ids = new Map();
  const opened = JSON.stringify(value).replace(/"m1\.([\w-]+)"/g, (cursor, held) => {
    const bytes = Buffer.from(held, "base64url");
    return bytes.toString("base64url") === held ? JSON.stringify(`m1 of ${bytes}`) : cursor;
  });
  const text = opened.replace(/\b(view|vev|mem|msg|pcl)_([0-9A-Z]{10})[0-9A-Z]{16}/g, (id, kind, at) => {
    if (!ids.has(id)) ids.set(id, `${kind}_${at}~${ids.size}`);
    return ids.get(id);
  });
  return JSON.parse(text);
}

/** The view journal, failing when it is told to. */
class Journal {
  constructor(clock) {
    this.inner = new InMemoryUiViewJournal({ clock });
    this.broken = [];
  }
  /** What to do when `method` is next asked of `viewId`. */
  fault(method, viewId) {
    const at = this.broken.findIndex((one) => one.method === method && (!one.viewId || one.viewId === viewId));
    return at < 0 ? undefined : this.broken.splice(at, 1)[0];
  }
  async ask(method, ...args) {
    const fault = this.fault(method, args[0]);
    if (fault?.error) throw thrown(fault.error);
    const answer = await this.inner[method](...args);
    if (!fault || !answer.view) return answer;
    // A journal that was changed by hand: the revision its view shows holds nothing, its comments or itself are gone.
    if (fault.lost === "revision") return { ...answer, hollow: [answer.view.currentRevision] };
    return { ...answer, view: fault.lost === "comments" ? { ...answer.view, feedback: [] } : undefined };
  }
  append = (...args) => this.ask("append", ...args);
  read = (...args) => this.ask("read", ...args);
  state = (...args) => this.ask("state", ...args);
  list = (...args) => this.ask("list", ...args);
  purge = (...args) => this.ask("purge", ...args);
  compact = (...args) => this.ask("compact", ...args);
}

const NO_RESOURCES = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};
const READS = {
  "runs.list": RunsListParamsSchema,
  "agents.list": AgentsListParamsSchema,
  "inputs.list": InputsListParamsSchema,
};

const principalOfCast = ({ permissions = [], device, id, credentialId, scope }) => ({
  kind: "credential",
  id,
  ...(credentialId ? { credentialId } : {}),
  scope: scope ?? { workflows: "*", runs: "all" },
  permissions: new Set(permissions),
  ...(device
    ? { device: { enrollmentId: "enrollment-1", audience: "mobile" }, mobilePermissions: new Set(["mobile.read"]) }
    : {}),
});

/** A daemon with the methods under test, who may call it, and what each call left behind. */
class World {
  constructor(cast) {
    this.cast = cast;
    this.at = T0;
    this.clock = { now: () => this.at, isoNow: () => new Date(this.at).toISOString() };
    this.answers = [];
    this.now = { told: [], log: [] };
  }

  principalOf(who) {
    return principalOfCast(this.cast[who]);
  }

  /** `bare` methods as they are, and behind the guard. */
  guard(bare, resolver = NO_RESOURCES) {
    const authorizer = new Authorizer({ resolver, ownership: new OwnershipStore() });
    return { bare, guarded: authorizer.guard(bare), authorizer };
  }

  async request({ who, method, params, on, bare, check, action }, turn) {
    const cast = this.cast[who];
    const tables = on === "reader" ? this.readerTables : this.main;
    const meta = {
      transport: cast.transport ?? "http",
      ...(cast.coordinator ? { coordinator: cast.coordinator } : {}),
      ...(cast.via ? { via: cast.via.hook ? cast.via : { ...cast.via, action } } : {}),
    };
    const principal = this.principalOf(who);
    const ctx = {
      ...(check
        ? {
            coordinatorWriteCheck: () => {
              this.now.log.push(["check"]);
              if (check.error) throw thrown(check.error);
            },
          }
        : {}),
      ...(cast.thread ? { coordinatorThread: cast.thread } : {}),
    };
    const text = JSON.stringify({ kind: "request", id: 1, method, params: resolved(params, this.answers, turn) });
    const { result, error } = await dispatch(
      text,
      bare ? tables.bare : tables.guarded,
      cast.nobody ? ctx : bindPrincipal(ctx, principal, meta),
      bare ? undefined : (name, exists) => tables.authorizer.checkOperation(principal, name, exists, meta),
    );
    return error ? { error } : { result };
  }

  /** What is not a request: `perform` says what each is. */
  async act(call) {
    try {
      return { result: (await this.perform(resolved(call, this.answers, 0))) ?? null };
    } catch (error) {
      return { error: failure(error) };
    }
  }

  /** Let everything run that a call set off. */
  async settle() {}

  async play(call) {
    this.at += call.after ?? 0;
    this.now = { told: [], log: [] };
    if (call.together) this.answers.push(...(await Promise.all(call.together.map((one) => this.request(one, 0)))));
    else if (call.act) this.answers.push(await this.act(call));
    else {
      let answer;
      for (let turn = 0; turn < (call.turns ?? 1); turn++) {
        if (turn) this.at += 1;
        answer = await this.request(call, turn);
      }
      this.answers.push(answer);
    }
    await this.settle();
    const { told, log } = this.now;
    return {
      answers: this.answers.slice(this.answers.length - (call.together?.length ?? 1)),
      // Of a call that is made many times over, only the last is told in full.
      told: call.turns ? [told.length, told.at(-1) ?? null] : told,
      log: call.turns ? [log.length, log.at(-1) ?? null] : log,
    };
  }
}

/** A daemon that keeps views, and one beside it that only reads the same journal. */
class ViewWorld extends World {
  constructor({ cast, quotas, callsPerMinute, reads }) {
    super(cast);
    Object.assign(this, { quotas, callsPerMinute, reads });
    this.journal = new Journal(this.clock);
    this.credentials = new Map();
    this.start();
    this.reader = this.service(true);
    this.readerTables = this.tables(this.reader);
  }

  service(readOnly) {
    return new UiViewService({
      journal: this.journal,
      readOnly,
      now: () => new Date(this.at),
      logger: { warn: (message, details) => this.now.log.push([message, details]) },
      quotas: this.quotas,
    });
  }

  start() {
    this.views = this.service(false);
    this.views.onChange((change) => this.now.told.push(["*", change]));
    for (const id of ["casey", "robin", undefined])
      this.views.changesFor(() => id).onChange((change) => this.now.told.push([id ?? "nobody", change]));
    this.main = this.tables(this.views);
  }

  tables(views) {
    const bare = {
      ...uiCatalogMethods(() => this.clock.isoNow()),
      ...uiViewMethods(views),
      ...uiFeedbackMethods(views),
      ...uiDataMethods({
        views,
        access: uiDataAccess({
          base: {},
          methods: () => tables.guarded,
          // Decides from the principal alone, as the guard's own does.
          authorizer: new Authorizer({ resolver: NO_RESOURCES, ownership: new OwnershipStore() }),
          current: (principal) => this.current(principal),
        }),
        limiter: new UiDataRateLimiter({ callsPerMinute: this.callsPerMinute, now: () => this.at }),
        now: () => new Date(this.at),
        report: ({ viewId, binding, error }) => this.now.log.push(["data", viewId, binding, failure(error)]),
      }),
      ...Object.fromEntries(
        Object.entries(this.reads).map(([name, { error, result }]) => [
          name,
          {
            params: READS[name],
            handle: async () => {
              if (error) throw thrown(error);
              return result;
            },
          },
        ]),
      ),
    };
    const tables = this.guard(bare);
    return tables;
  }

  /** The credential behind `principal` as it stands now. */
  current(principal) {
    const changed = this.credentials.get(principal.credentialId);
    if (changed?.revoked) throw authInvalid();
    return changed ? principalOfCast(changed) : principal;
  }

  async perform({ act, ...params }) {
    const views = params.on === "reader" ? this.reader : this.views;
    switch (act) {
      case "sweep":
        return views.sweep();
      case "restart":
        await this.views.close();
        return this.start();
      case "append":
        return this.journal.inner.append(params.viewId, params.input);
      case "break":
        return void this.journal.broken.push(params.fault);
      case "credential":
        return void this.credentials.set(params.credentialId, params.now);
      case "validated":
        return views.validated(params.of, params.actor);
      case "delete":
        return views.delete(
          { viewId: params.viewId },
          { actor: { principalId: "casey" }, authority: params.authority },
        );
    }
    throw new Error(`no act ${act}`);
  }

  /** Every read of `views`, as each of the two owners. */
  async everything(views) {
    const all = {};
    for (const principalId of ["casey", "robin"]) {
      const { views: listed, quotas } = await views.list({}, { principalId });
      const each = [];
      for (const { id: viewId } of listed)
        each.push([
          await views.get({ viewId }, { principalId }),
          (await views.feedbackList({ viewId }, { principalId })).feedback,
        ]);
      all[principalId] = { listed, quotas, each };
    }
    return all;
  }

  async end() {
    this.journal.broken = [];
    this.now = { told: [], log: [] };
    const journal = {};
    for (const viewId of await this.journal.inner.list()) journal[viewId] = await this.journal.inner.read(viewId);
    const held = await this.everything(this.views);
    const read = await this.everything(this.service(true));
    return { journal, held, same: JSON.stringify(held) === JSON.stringify(read), log: this.now.log };
  }
}

const OWNER = ["ui.read", "ui.propose", "ui.manage", "ui.data.read", "runs.read", "agents.read"];
const CAST = {
  casey: { id: "casey", credentialId: "c_owner", permissions: OWNER },
  // The same person's agent, a client that only looks, and the daemon's own gateway for two threads.
  agent: { id: "casey", credentialId: "c_agent", permissions: ["ui.read", "ui.propose"] },
  looker: { id: "casey", credentialId: "c_look", permissions: ["ui.read", "ui.data.read"], transport: "socket" },
  thread: {
    id: "casey",
    credentialId: "c_owner",
    permissions: OWNER,
    transport: "coordinator",
    coordinator: { threadId: "thr_a" },
  },
  approved: {
    id: "casey",
    credentialId: "c_owner",
    permissions: OWNER,
    transport: "coordinator",
    coordinator: { threadId: "thr_b", actionId: "act_1" },
  },
  gateway: { id: "casey", credentialId: "c_owner", permissions: ["ui.read", "ui.propose"], transport: "coordinator" },
  loopback: { id: "casey", permissions: OWNER, transport: "socket" },
  robin: { id: "robin", credentialId: "c_robin", permissions: OWNER, transport: "dashboard" },
  helper: { id: "robin", credentialId: "c_helper", permissions: ["ui.read", "ui.propose"] },
  // Someone with no view of their own, an agent of a run, a phone, and nobody.
  reader: { id: "reader", credentialId: "c_reader", permissions: ["ui.read"] },
  worker: { id: "bot", credentialId: "c_bot", permissions: ["runs.read"], transport: "hook" },
  phone: { id: "casey", credentialId: "c_phone", permissions: OWNER, device: true },
  nobody: { id: "nobody", permissions: OWNER, nobody: true },
};

function chooser(random) {
  const int = (below) => Math.floor(random() * below);
  const pick = (items) => items[int(items.length)];
  const chance = (of) => random() < of;
  /** One of `[weight, value]`. */
  const weighed = (items) => {
    let left = random() * items.reduce((sum, [weight]) => sum + weight, 0);
    return items.find(([weight]) => (left -= weight) < 0)?.[1] ?? items[0][1];
  };
  return { random, int, pick, chance, weighed };
}

const stack = (children) => ({ id: "root", kind: "stack", children });
const note = (id, text = "Root runs only.") => ({ id, kind: "note", text });
const run = { field: "run", label: "Run", as: "object" };

/** Components with what they need of a spec's data. */
const PARTS = {
  note: () => [note("why"), {}],
  waiting: () => [
    {
      id: "waiting-stat",
      kind: "stat",
      label: "Waiting on you",
      value: { data: "waiting", field: "$count" },
      noun: "input",
    },
    { waiting: { source: "inputs.list", limit: 20 } },
  ],
  table: ({ pick }) => [
    {
      id: "runs-table",
      kind: "table",
      data: "active",
      columns: [run, { field: "status", label: "Status", as: "status" }],
    },
    {
      active: {
        source: "runs.list",
        params: { status: [pick(["running", "failed"])], roots: true },
        limit: pick([1, 5, 50]),
      },
    },
  ],
  week: ({ pick }) => [
    { id: "week-status", kind: "status-counts", data: "week" },
    { week: { source: "runs.countByStatus", params: { createdWithin: pick(["P1D", "P7D"]) } } },
  ],
  agents: () => [
    {
      id: "agent-list",
      kind: "list",
      data: "agents",
      primary: { field: "agent", as: "object" },
      status: { field: "health" },
    },
    { agents: { source: "agents.list" } },
  ],
  days: ({ pick }) => [
    { id: "days", kind: "timeline", data: "days" },
    { days: { source: "runs.countByTime", params: { window: pick(["P1D", "P7D"]) } } },
  ],
};

function validSpec(choose, title) {
  const { pick, chance, int, random } = choose;
  const parts = Object.keys(PARTS)
    .sort(() => random() - 0.5)
    .slice(0, pick([1, 1, 1, 2, 3]));
  const [children, data] = [[], {}];
  for (const part of parts) {
    const [node, needs] = PARTS[part](choose);
    children.push(chance(0.2) ? { id: `in-${node.id}`, kind: "section", title: "Inside", children: [node] } : node);
    Object.assign(data, needs);
  }
  return {
    spec: { major: 1, minor: parts.includes("days") || chance(0.3) ? 1 : 0 },
    title,
    ...(chance(0.2) ? { summary: `What is on, take ${int(9)}.` } : {}),
    data,
    root: children.length === 1 && chance(0.5) ? children[0] : stack(children),
  };
}

/** A spec that some other build wrote, which this one does not take. */
const NEWER = '{"10":1,"9":[],"title":"Newer"}';

const TITLES = [
  "Active work",
  "Active work",
  "What waits on you",
  "Runs of the week",
  "Überblick: läuft",
  "Active Work Dashboard",
  "Go 🚀 now",
  "日本語の表",
  "password=hunter2 sk-ant-api03-abcdef",
];

/** Ways for a spec not to be one, or to be one with something said about it. */
const FAULTS = [
  () => null,
  () => "a spec",
  () => [],
  () => ({}),
  (spec) => ({ ...spec, spec: { major: 2, minor: 0 } }),
  (spec) => ({ ...spec, spec: { major: 1, minor: 9 } }),
  (spec) => ({ ...spec, spec: "1.0" }),
  (spec) => ({ ...spec, title: "" }),
  (spec) => ({ ...spec, title: " Untrimmed" }),
  (spec) => ({ ...spec, title: "Cafe\u0301" }),
  (spec) => ({ ...spec, title: "Hid\u200bden" }),
  (spec) => ({ ...spec, title: "<x*81>" }),
  (spec) => ({ ...spec, summary: "<x*70000>" }),
  (spec) => ({ ...spec, summary: "<deep*60>" }),
  (spec) => ({ ...spec, root: "<notes*201>" }),
  (spec) => ({ ...spec, root: stack("<notes*201>") }),
  (spec) => ({ ...spec, root: stack("<notes*3>") }),
  (spec) => ({ ...spec, style: "color: red", onLoad: "x" }),
  (spec) => ({ ...spec, constructor: 1 }),
  (spec) => ({ ...spec, data: { ...spec.data, unused: { source: "plans.list" } } }),
  (spec) => ({ ...spec, data: { ...spec.data, "1st": { source: "plans.list" } } }),
  (spec) => ({ ...spec, data: { ...spec.data, odd: { source: "store.secrets" } } }),
  (spec) => ({ ...spec, data: { ...spec.data, odd: { source: "agents.sessionSlots", limit: 3 } } }),
  (spec) => ({ ...spec, data: {} }),
  (spec) => ({ ...spec, root: stack([spec.root, spec.root]) }),
  (spec) => ({ ...spec, root: stack([spec.root, note("n1", "Tab\there"), note("n2", "1\n2\n3\n4\n5\n6\n7\n8\n9")]) }),
  (spec) => ({
    ...spec,
    root: stack([
      { id: "form", kind: "form", children: [] },
      { id: "s", kind: "stat", label: "S", value: { data: "gone", field: "$count" } },
    ]),
  }),
  (spec) => ({
    ...spec,
    root: stack([note("n1"), note("n2"), note("n3"), note("n4"), note("n5"), note("n6"), note("n7")]),
  }),
  (spec) => {
    let root = note("last");
    for (let depth = 0; depth < 8; depth++)
      root = { id: `s${depth}`, kind: "section", title: "Down", children: [root] };
    return { ...spec, data: {}, root };
  },
];

const nodeIds = (node) => [node.id, ...(node.children ?? []).flatMap(nodeIds)];

/** A list of calls, each chosen by what the ones before it left. */
async function viewCalls(choose, options, length) {
  const { pick, chance, int, weighed } = choose;
  const world = new ViewWorld({ cast: CAST, ...options });
  const calls = [];
  let count = 0;
  const state = () => [...world.views.states.values()];
  const place = (viewId, key = "view") => {
    const at = world.answers.findIndex(({ result }) =>
      key === "view" ? result?.view?.id === viewId : result?.feedback?.id === viewId,
    );
    return at < 0 ? (key === "view" ? NEVER.view : NEVER.feedback) : key === "view" ? `<${at}>` : `<${at}.feedback>`;
  };
  const title = () => (chance(0.5) ? `${pick(TITLES.slice(0, 3))} ${++count}` : pick(TITLES));
  const spec = (faulty = 0.08) => {
    const good = validSpec(choose, title());
    return chance(faulty) ? pick(FAULTS)(good) : good;
  };
  /** Someone who may do it for the owner of `view`, mostly. */
  const someone = (view, write) => {
    if (chance(0.12)) return pick(Object.keys(CAST));
    if (view?.owner === "robin") return chance(0.8) ? "robin" : pick(["helper", "casey", "agent"]);
    if (write === "save")
      return weighed([
        [4, "casey"],
        [3, "agent"],
        [3, "thread"],
        [2, "approved"],
        [1, "gateway"],
        [1, "loopback"],
        [2, "robin"],
        [1, "helper"],
      ]);
    if (write)
      return weighed([
        [10, "casey"],
        [1, "loopback"],
        [1, "agent"],
        [1, "thread"],
        [1, "robin"],
      ]);
    return weighed([
      [6, "casey"],
      [2, "agent"],
      [2, "looker"],
      [2, "thread"],
      [1, "robin"],
      [1, "reader"],
    ]);
  };
  const gone = () => (calls.length && chance(0.7) ? `<${int(world.answers.length)}>` : NEVER.view);
  const params = {
    save: (view) => {
      if (!view) return { spec: spec(0.15), ...(chance(0.2) ? { note: pick(["First cut.", "a\nb", " x"]) } : {}) };
      const latest = view.revisions.at(-1);
      const open = view.feedback.filter((item) => !item.resolvedAt);
      return {
        viewId: place(view.id),
        expectedRevision: chance(0.88) ? view.latestRevision : Math.max(1, view.latestRevision + pick([-1, 1, 7])),
        spec: chance(0.1) ? JSON.parse(latest.spec) : spec(),
        ...(chance(0.3) ? { note: `Take ${view.latestRevision + 1}.` } : {}),
        ...(open.length && chance(0.4)
          ? { addresses: [...new Set([pick(open).id, pick(view.feedback).id])].map((id) => place(id, "feedback")) }
          : chance(0.04)
            ? { addresses: pick([[NEVER.feedback], [NEVER.feedback, NEVER.feedback], []]) }
            : {}),
      };
    },
    activate: (view) => ({
      viewId: view ? place(view.id) : gone(),
      revision: view && chance(0.85) ? pick(view.revisions).number : 1 + int(9),
    }),
    pin: (view) => ({ viewId: view ? place(view.id) : gone() }),
    unpin: (view) => ({ viewId: view ? place(view.id) : gone() }),
    rename: (view) => ({
      viewId: view ? place(view.id) : gone(),
      title: view && chance(0.15) ? view.title : pick([...TITLES, `Renamed ${int(99)}`, "", "two\nlines", "Title "]),
    }),
    delete: (view) => ({ viewId: view ? place(view.id) : gone() }),
    list: () => ({
      ...(chance(0.3) ? { status: pick(["draft", "kept"]) } : {}),
      ...(chance(0.2) ? { pinned: chance(0.5) } : {}),
      ...(chance(0.25) ? { threadId: pick(["thr_a", "thr_b", "thr_none"]) } : {}),
    }),
    get: (view) => ({
      viewId: view ? place(view.id) : gone(),
      ...(chance(0.5) ? { revision: view && chance(0.8) ? pick(view.revisions).number : 1 + int(60) } : {}),
    }),
    add: (view) => {
      const revision = view && chance(0.9) ? pick(view.revisions) : undefined;
      return {
        viewId: view ? place(view.id) : gone(),
        revision: revision?.number ?? 1 + int(9),
        ...(chance(0.5)
          ? {
              nodeId:
                revision && chance(0.8)
                  ? pick(nodeIds(JSON.parse(revision.spec).root ?? note("root")))
                  : pick(["root", "gone", "no id"]),
            }
          : {}),
        text: chance(0.85)
          ? pick(["Too wide.", "Show the failed ones first.", "Größer 🙂 bitte.", "token ghp_0123456789abcdef"])
          : pick(["a\nb", "  ", "", "<x*3000>"]),
      };
    },
    resolve: (view) => ({
      viewId: view ? place(view.id) : gone(),
      feedbackId: view?.feedback.length && chance(0.9) ? place(pick(view.feedback).id, "feedback") : NEVER.feedback,
    }),
    comments: (view) => ({ viewId: view ? place(view.id) : gone(), ...(chance(0.4) ? { open: chance(0.5) } : {}) }),
    query: (view) => {
      const revision = view && chance(0.92) ? pick(view.revisions) : undefined;
      const ids = revision ? Object.keys(JSON.parse(revision.spec).data ?? {}) : [];
      return {
        viewId: view ? place(view.id) : gone(),
        revision: revision?.number ?? 1 + int(9),
        ...(chance(0.3) ? { bindings: [...new Set([pick([...ids, "gone"]), pick([...ids, "active"])])] } : {}),
      };
    },
    validate: () => ({ spec: spec(0.6) }),
    catalog: () => ({ all: true }),
  };
  const METHODS = {
    save: "ui.views.save",
    activate: "ui.views.activate",
    pin: "ui.views.pin",
    unpin: "ui.views.unpin",
    rename: "ui.views.rename",
    delete: "ui.views.delete",
    list: "ui.views.list",
    get: "ui.views.get",
    add: "ui.feedback.add",
    resolve: "ui.feedback.resolve",
    comments: "ui.feedback.list",
    query: "ui.data.query",
    validate: "ui.views.validate",
    catalog: "ui.catalog",
  };
  const WRITES = ["save", "activate", "pin", "unpin", "rename", "delete", "add", "resolve"];
  const request = (name, view) => {
    const write = WRITES.includes(name) && name;
    const given = params[name](view);
    const spoil =
      chance(0.02) &&
      pick([{ owner: "robin" }, { viewId: "view_1" }, { revision: 0 }, { revision: "1" }, { expectedRevision: 1 }]);
    return {
      who: someone(view, write),
      method: METHODS[name],
      params: spoil ? { ...given, ...spoil } : given,
      ...(chance(write ? 0.03 : 0.2) ? { on: "reader" } : {}),
      ...(chance(0.08) ? { bare: true } : {}),
      ...(name === "save" && chance(0.15)
        ? {
            check: chance(0.5)
              ? {}
              : {
                  error: pick([
                    { message: "The thread was closed." },
                    { code: "AUTH_FORBIDDEN", message: "The approval was withdrawn.", details: { actionId: "act_1" } },
                  ]),
                },
          }
        : {}),
    };
  };
  const chosen = () => (state().length && chance(0.93) ? pick(state()).view : undefined);
  const one = () => {
    const name = weighed([
      [state().length < 3 ? 30 : 8, "new"],
      [20, "save"],
      [9, "activate"],
      [5, "pin"],
      [4, "unpin"],
      [6, "rename"],
      [3, "delete"],
      [7, "list"],
      [9, "get"],
      [12, "add"],
      [7, "resolve"],
      [4, "comments"],
      [6, "query"],
      [3, "validate"],
      [0.5, "catalog"],
    ]);
    // What only a view with a comment or a pin can answer is mostly asked of one that has it.
    const fit = { resolve: (view) => view.feedback.some((item) => !item.resolvedAt), unpin: (view) => view.pinned }[
      name
    ];
    const fitting = fit && chance(0.8) ? state().filter(({ view }) => fit(view)) : [];
    const asked = name === "new" ? request("save") : request(name, fitting.length ? pick(fitting).view : chosen());
    return name === "query" && chance(0.2) ? { ...asked, turns: 4 } : asked;
  };
  const act = () => {
    const view = chosen();
    const viewId = view ? place(view.id) : gone();
    const author = weighed([
      [6, { kind: "person", principal: view?.owner ?? "casey" }],
      [2, { kind: "agent", principal: view?.owner ?? "casey", via: { route: "coordinator", threadId: "thr_c" } }],
      [1, { kind: "agent", principal: "mallory" }],
      [1, { kind: "system" }],
    ]);
    return weighed([
      [4, { act: "sweep", ...(chance(0.1) ? { on: "reader" } : {}) }],
      [3, { act: "restart" }],
      [
        5,
        {
          act: "append",
          viewId,
          input: {
            author,
            ...pick([
              { type: "view.deleted", payload: chance(0.5) ? { reason: "expired" } : {} },
              { type: "view.pinned", payload: {} },
              { type: "view.unpinned", payload: {} },
              { type: "view.kept", payload: {} },
              { type: "view.renamed", payload: { title: "By another process" } },
              { type: "view.activated", payload: { revision: 1 } },
              {
                type: "view.revised",
                payload: {
                  number: (view?.latestRevision ?? 0) + 1,
                  spec: NEWER,
                  digest: uiSpecDigest(chance(0.9) ? NEWER : "{}"),
                },
              },
            ]),
          },
        },
      ],
      [
        5,
        {
          act: "break",
          fault: {
            method: pick(["append", "state", "state", "list", "purge", "purge", "compact"]),
            ...(view && chance(0.5) ? { viewId } : {}),
            ...(chance(0.15)
              ? { method: "state", lost: pick(["revision", "comments", "comments", "view"]) }
              : {
                  error: pick([
                    { message: "ENOSPC: no space left on device" },
                    { code: "RETRY_CONFLICT", message: "it kept moving", details: { viewId: "?" } },
                  ]),
                }),
          },
        },
      ],
      [
        2,
        {
          act: "credential",
          credentialId: pick(["c_owner", "c_look"]),
          now: pick([
            { revoked: true },
            { id: "casey", credentialId: "c_owner", permissions: ["ui.data.read"] },
            { id: "mallory", credentialId: "c_owner", permissions: OWNER },
          ]),
        },
      ],
      [
        2,
        {
          act: "validated",
          of: { viewId, revision: view && chance(0.8) ? pick(view.revisions).number : 3 },
          ...(chance(0.9) ? { actor: { principalId: view?.owner ?? "casey" } } : {}),
        },
      ],
      // What no method does: a proposer that deletes, and a daemon that only reads.
      [1, { act: "delete", viewId, ...pick([{ authority: "proposer" }, { authority: "owner", on: "reader" }]) }],
    ]);
  };
  const next = () => {
    // What a lost comment is noticed by.
    if (calls.at(-1)?.fault?.lost === "comments" && chance(0.7)) return request("add", chosen());
    if (chance(0.06))
      return {
        together: Array.from({ length: 2 + int(2) }, () =>
          request(pick(WRITES), state().length ? pick(state()).view : undefined),
        ),
      };
    return chance(0.14) ? act() : one();
  };
  while (calls.length < length) {
    // At least a millisecond, so that two views never have ids of one time, whose order is random.
    const after =
      1 +
      weighed([
        [8, int(9)],
        [6, int(40 * SECOND)],
        [4, int(HOUR)],
        [2, int(DAY)],
        [1, 2 * DAY + int(14 * DAY)],
        [0.3, -int(MINUTE)],
      ]);
    const call = next();
    // Not two new views at once, for the same reason.
    if (call.together?.filter(({ params: { viewId } }) => viewId === undefined).length > 1) continue;
    const played = { after, ...call };
    calls.push(played);
    await world.play(played);
  }
  return { cast: CAST, ...options, calls };
}

/** One view with every revision, and one with every comment, that a view may hold. */
function fullViews() {
  const of = (who, method, params, more = {}) => ({ after: 1000, who, method, params, ...more });
  const small = (title) => ({ spec: { major: 1, minor: 0 }, title, data: {}, root: note("root") });
  const add = { viewId: "<0>", revision: 1, text: "Comment <turn>." };
  const save = { viewId: "<0>", expectedRevision: "<turn+1>", spec: small("Take <turn>") };
  return {
    revisions: [
      of("casey", "ui.views.save", { spec: small("The first") }),
      of("casey", "ui.feedback.add", { viewId: "<0>", revision: 1, text: "On the first." }),
      of("agent", "ui.views.save", save, { turns: 49 }),
      of("casey", "ui.views.activate", { viewId: "<0>", revision: 3 }),
      of(
        "agent",
        "ui.views.save",
        { ...save, expectedRevision: "<turn+50>", spec: small("More <turn>"), addresses: ["<1.feedback>"] },
        { turns: 1 },
      ),
      of(
        "agent",
        "ui.views.save",
        { ...save, expectedRevision: "<turn+51>", spec: small("Yet more <turn>") },
        { turns: 4 },
      ),
      { after: 1, act: "break", fault: { method: "compact", error: { message: "EIO: i/o error" } } },
      of("agent", "ui.views.save", { ...save, expectedRevision: 55, spec: small("The last") }),
      of("casey", "ui.views.get", { viewId: "<0>" }),
      of("casey", "ui.views.get", { viewId: "<0>", revision: 1 }),
      of("casey", "ui.views.activate", { viewId: "<0>", revision: 2 }),
      of("casey", "ui.feedback.add", { viewId: "<0>", revision: 1, text: "It is gone." }),
      of("casey", "ui.feedback.list", { viewId: "<0>" }),
    ],
    comments: [
      of("casey", "ui.views.save", { spec: small("Much said") }),
      of("casey", "ui.feedback.add", { ...add, text: "The first." }),
      of("casey", "ui.feedback.add", add, { turns: 200 }),
      of("casey", "ui.feedback.resolve", { viewId: "<0>", feedbackId: "<1.feedback>" }),
      of("casey", "ui.feedback.add", { ...add, nodeId: "root" }, { turns: 2 }),
      of("agent", "ui.feedback.list", { viewId: "<0>", open: false }),
      of("agent", "ui.feedback.list", { viewId: "<0>" }),
      of("casey", "ui.views.delete", { viewId: "<0>" }),
    ],
  };
}

const READ_ANSWERS = [
  {
    "runs.list": {
      result: {
        runs: [
          {
            runId: "run_1",
            name: "Fix the \u202elogin",
            workflowId: "ship",
            status: "running",
            createdAt: "2026-12-20T08:00:00.000Z",
          },
          { runId: "run_2", workflowId: "fix", status: "failed", createdAt: "2026-12-19T08:00:00.000Z" },
        ],
        total: 2,
        asOf: "2026-12-20T09:00:00.000Z",
      },
    },
    "agents.list": { result: { agents: [{ id: "claude", health: "healthy" }], asOf: "2026-12-20T09:00:00.000Z" } },
    "inputs.list": { error: { message: "the store is away" } },
  },
  {
    "runs.list": { error: { code: "AUTH_FORBIDDEN", message: "not permitted" } },
    "agents.list": { error: { code: "RUN_NOT_FOUND", message: "no run" } },
    "inputs.list": { result: { inputs: [{}, {}], asOf: "yesterday" } },
  },
  // A daemon that does not answer the others.
  { "runs.list": { result: { runs: [], total: 0, asOf: "2026-12-20T09:00:00.000Z" } } },
];

async function playViews({ calls, ...options }) {
  const world = new ViewWorld(options);
  const played = [];
  for (const call of calls) played.push(await world.play(call));
  return numbered({ played, end: await world.end() });
}

// ------------------------------------------------------------------------------------------ peers

/** `target` whose methods fail, or answer nothing, once each time they are told to. */
function breaking(target, faults) {
  return new Proxy(target, {
    get(_, name) {
      const own = target[name];
      if (typeof own !== "function") return own;
      return (...args) => {
        const at = faults.findIndex((one) => one.method === name);
        const [fault] = at < 0 ? [] : faults.splice(at, 1);
        if (fault?.error) return Promise.reject(thrown(fault.error));
        return fault ? Promise.resolve(undefined) : own.apply(target, args);
      };
    },
  });
}

/** With the flags on that a daemon needs for these: they decide what an owner's credential holds. */
async function flagged(work) {
  const before = process.env.ORRERY_EXPERIMENTAL;
  process.env.ORRERY_EXPERIMENTAL = "project-memory,peer-collaboration,coordinator";
  try {
    return await work();
  } finally {
    if (before === undefined) delete process.env.ORRERY_EXPERIMENTAL;
    else process.env.ORRERY_EXPERIMENTAL = before;
  }
}

const only = (table, prefix) => Object.fromEntries(Object.entries(table).filter(([name]) => name.startsWith(prefix)));

/** A daemon whose runs' steps talk to each other. Nobody's id is made up but a message's and a claim's. */
class PeerWorld extends World {
  constructor({ cast, runs, limits, maxCachedRoots, groupBounds, threads }) {
    super(cast);
    this.runs = structuredClone(runs);
    this.faults = [];
    this.presence = new Set();
    this.service = new JournalPeerService({
      journal: new InMemoryMailboxJournal(this.clock),
      clock: () => this.at,
      limits,
      presence: (participant, { waiting }) =>
        waiting ? "listening" : participant.label.startsWith("B") ? "busy" : "idle",
      artifactVisible: ({ artifactId }) => !artifactId.startsWith("hidden"),
    });
    const service = breaking(this.service, this.faults);
    const run = async (runId) => {
      const { error, ...facts } = this.runs[runId] ?? {};
      if (error) throw thrown(error);
      return this.runs[runId] && !facts.unknown ? facts : undefined;
    };
    this.model = peersModel({
      // Presence as the call says, for the service's own is told on a timer.
      service: new Proxy(service, {
        get: (_, name) =>
          name === "onPresenceChange"
            ? (listener) => (this.presence.add(listener), () => this.presence.delete(listener))
            : service[name],
      }),
      run,
      now: () => this.clock.isoNow(),
      warn: (message) => this.now.log.push(["warn", message]),
      maxCachedRoots,
    });
    const principalPeers = principalPeersModel({
      service,
      scopeOf: (runId) => this.model.scopeOf(runId),
      threadOwner: async (threadId) => threads[threadId],
      groupBound: (group) => groupBounds[group],
    });
    const resolver = { ...NO_RESOURCES, run };
    this.main = this.guard(only(methodsFor({ peers: this.model, control: {}, principalPeers }), "peers."), resolver);
    this.readerTables = this.guard(only(methodsFor({ peers: this.model }), "peers."), resolver);
    this.model.changes.onChange((change) => this.now.told.push(change));
  }

  /** Let every change find its run, and say who of the cast may be told of it. */
  async settle() {
    for (let i = 0; i < 4; i++) await new Promise((resolve) => setImmediate(resolve));
    const told = [];
    for (const { runId, seq, presence } of this.now.told) {
      const may = [];
      for (const who of Object.keys(this.cast)) {
        const allowed = this.main.authorizer.allowsNotification(this.principalOf(who), "peers.changed", { runId, seq });
        if (await allowed.catch(() => false)) may.push(who);
      }
      told.push([runId, seq, presence ?? false, may]);
    }
    this.now.told = told;
  }

  async perform({ act, ...call }) {
    const { service } = this;
    switch (act) {
      case "register": {
        const { participantId, generation } = await service.register(call.input);
        return { participantId, generation };
      }
      case "advance": {
        const { generation } = await service.advanceGeneration(call.input);
        return { generation };
      }
      case "close":
        return service.close(call.input);
      case "send": {
        const { messageId, replayed, recipients, expiresAt } = await service.send(call.as, call.input);
        return { messageId, replayed, recipients, expiresAt };
      }
      case "claim": {
        const { claimId, messages } = await service.claim(call.as, { via: "tools", maxMessages: call.max });
        return { ...(claimId === undefined ? {} : { claimId }), messages: messages.length };
      }
      case "confirm":
        return service.confirm(call.as, call.claimId);
      case "release":
        return service.release(call.as, call.claimId, call.options);
      case "sweep":
        return service.sweep(call.scopeId);
      case "presence":
        for (const listener of this.presence) listener({ scopeId: call.scopeId, seq: call.seq });
        return;
      case "run":
        this.runs[call.runId] = call.facts;
        return;
      case "break":
        this.faults.push(call.fault);
        return;
    }
    throw new Error(`no act ${act}`);
  }

  /** Every read of every run, as one who may read them all. */
  async end() {
    this.faults.length = 0;
    this.now = { told: [], log: [] };
    const all = {};
    for (const runId of Object.keys(this.runs)) {
      const read = async (method, params) => {
        const answer = await this.request({ who: "casey", method, params: { runId, ...params } }, 0);
        return answer.result ?? answer.error.code;
      };
      const root = await this.model.changes.rootOf(runId);
      all[runId] = [root ?? null];
      if (root !== runId) continue;
      const { messages } = await read("peers.messages.list", { limit: 200 });
      const bodies = [];
      for (const { messageId } of messages) bodies.push((await read("peers.messages.get", { messageId })).message.body);
      all[runId].push(await read("peers.participants.list"), messages, bodies);
    }
    return all;
  }
}

const RUNS_AND_PEERS = ["runs.read", "runs.control", "peers.use", "peers.participate"];
const PEER_CAST = {
  casey: { id: "casey", credentialId: "c_owner", permissions: RUNS_AND_PEERS },
  viewer: { id: "viewer", credentialId: "c_view", permissions: ["runs.read"], transport: "dashboard" },
  // Only the runs they started, only the runs of one workflow, and neither with the grant to read them.
  robin: {
    id: "robin",
    credentialId: "c_robin",
    permissions: RUNS_AND_PEERS,
    scope: { workflows: "*", runs: "owned" },
  },
  fixer: {
    id: "fixer",
    credentialId: "c_fix",
    permissions: ["runs.read", "runs.control"],
    scope: { workflows: ["fix"], runs: "all" },
  },
  blind: { id: "blind", credentialId: "c_blind", permissions: ["agents.read"] },
  phone: { id: "casey", credentialId: "c_phone", permissions: RUNS_AND_PEERS, device: true },
  local: { id: "casey", permissions: RUNS_AND_PEERS, nobody: true },
  // Threads: an approved action of one, and the reads that are made for one.
  acting: {
    id: "casey",
    credentialId: "c_owner",
    permissions: RUNS_AND_PEERS,
    transport: "coordinator",
    via: { coordinator: "thr_a" },
  },
  reading: {
    id: "casey",
    credentialId: "c_owner",
    permissions: RUNS_AND_PEERS,
    transport: "coordinator",
    thread: "thr_a",
  },
  second: {
    id: "casey",
    credentialId: "c_owner",
    permissions: RUNS_AND_PEERS,
    transport: "coordinator",
    via: { coordinator: "thr_c" },
    thread: "thr_c",
  },
  crossed: {
    id: "casey",
    credentialId: "c_owner",
    permissions: RUNS_AND_PEERS,
    transport: "coordinator",
    via: { coordinator: "thr_a" },
    thread: "thr_c",
  },
  closed: {
    id: "casey",
    credentialId: "c_owner",
    permissions: RUNS_AND_PEERS,
    transport: "coordinator",
    via: { coordinator: "thr_gone" },
  },
  theirs: {
    id: "robin",
    credentialId: "c_robin",
    permissions: RUNS_AND_PEERS,
    transport: "coordinator",
    via: { coordinator: "thr_b" },
    scope: { workflows: "*", runs: "owned" },
  },
  thief: {
    id: "robin",
    credentialId: "c_robin",
    permissions: RUNS_AND_PEERS,
    transport: "coordinator",
    via: { coordinator: "thr_a" },
  },
  hook: {
    id: "casey",
    credentialId: "c_owner",
    permissions: RUNS_AND_PEERS,
    transport: "hook",
    via: { hook: "h1", delivery: "d1" },
  },
};
const THREADS = { thr_a: "casey", thr_c: "casey", thr_b: "robin" };
const RUNS = {
  run_ship: { workflowId: "ship", startedBy: "casey" },
  run_ship_child: { workflowId: "ship::build", parentRunId: "run_ship" },
  run_ship_deep: { workflowId: "ship::test", parentRunId: "run_ship_child" },
  run_fix: { workflowId: "fix", startedBy: "robin" },
  run_fix_child: { workflowId: "fix::one", parentRunId: "run_fix" },
  // Known only later, not at all any more, unreadable, and one that is its own parent.
  run_late: { unknown: true },
  run_orphan: { workflowId: "ship", parentRunId: "run_gone" },
  run_torn: { error: { message: "run log unreadable" } },
  run_circle: { workflowId: "ship", parentRunId: "run_circle" },
};
const ROOTS = [...Array(6).fill("run_ship"), ...Array(4).fill("run_fix"), "run_late"];
const DELIVERY = ["pending", "claimed", "received", "acknowledged", "expired", "cancelled", "undeliverable", "failed"];

async function peerCalls(choose, options, length) {
  const { pick, chance, int, weighed } = choose;
  const world = new PeerWorld(options);
  const calls = [];
  const people = [];
  const placeOf = (key, id) => {
    const at = world.answers.findIndex(({ result }) => result && HELD[key](result) === id);
    return at < 0 ? NEVER[key] : `<${at}.${key}>`;
  };
  const treeOf = (root) => Object.keys(RUNS).filter((id) => id.startsWith(root));
  const caller = ({ root, id, generation }) => ({
    scopeId: peerRunScopeId(root),
    participantId: id,
    generation: chance(0.95) ? generation : generation + 1,
  });
  const messagesOf = async (root) => (await world.service.messages(peerRunScopeId(root), { limit: 200 })).items;
  /** A message of the scope, or one of another. */
  const message = async (root) => {
    const held = await messagesOf(chance(0.93) ? root : pick(ROOTS));
    return held.length && chance(0.95) ? placeOf("message", pick(held).envelope.messageId) : NEVER.message;
  };
  const said = () => pick(["Done with the parser.", "Größer 🙂?", "line one\nline two", "<x*900>", "Is <turn> fine?"]);
  const reading = (root) =>
    weighed([
      [8, "casey"],
      [3, "viewer"],
      [root === "run_fix" ? 4 : 1, "robin"],
      [root === "run_fix" ? 3 : 1, "fixer"],
      [0.5, "blind"],
      [0.5, "phone"],
      [1, "local"],
    ]);
  const acting = (root) =>
    weighed([
      [6, "acting"],
      [1, "second"],
      [0.5, "crossed"],
      [0.4, "closed"],
      [root === "run_fix" ? 5 : 0.5, "theirs"],
      [0.5, "thief"],
      [0.3, "casey"],
      [0.3, "hook"],
      [0.3, "reading"],
    ]);
  const inbox = (root) =>
    weighed([
      [7, "reading"],
      [2, "acting"],
      [1.5, "second"],
      [root === "run_fix" ? 5 : 0.5, "theirs"],
      [0.5, "crossed"],
      [0.4, "thief"],
      [0.3, "casey"],
      [0.3, "hook"],
    ]);

  const register = () => {
    const root = pick(ROOTS);
    const name = `${pick(["A", "B", "b", "Ä", "z"])}${pick(["", "", "1", "-2"])}`;
    const again = people.length && chance(0.1) ? pick(people) : undefined;
    const step = again?.step ?? `step_${people.length}`;
    return {
      act: "register",
      input: {
        scope: { kind: "run", scopeId: peerRunScopeId(again?.root ?? root), rootRunId: again?.root ?? root },
        binding: {
          kind: "step",
          runId: again?.run ?? pick(treeOf(root)),
          delegationId: step,
          nodeId: `node-${name}`,
          ...(chance(0.2) ? { branchKey: "b1" } : {}),
        },
        groups: pick([["team"], ["team"], ["team", "ops"], ["ops"]]),
        ...(chance(0.4) ? { role: "critic" } : {}),
        label: again?.label ?? name,
        ownerPrincipalId: "casey",
        attempt: { stepRunId: step },
        can: pick([
          ["discover", "send", "receive"],
          ["discover", "send", "receive"],
          ["discover", "send", "receive"],
          ["receive"],
        ]),
        deliveryMode: pick(["tools", "tools", "checkpoint"]),
        steer: chance(0.3),
        inboxTurns: 1,
        ...(chance(0.1)
          ? { bridged: { workspaceId: "ws_far", remoteParticipantId: keyedId("ppt", "far", step) } }
          : {}),
      },
    };
  };
  const send = async () => {
    const able = people.filter(
      (one) => !one.closed && one.input?.can.includes("send") && one.input.deliveryMode === "tools",
    );
    const from = pick(able.length && chance(0.93) ? able : people);
    const near = people.filter((one) => one.root === from.root && one.id !== from.id);
    const shares = (one) => !one.closed && one.groups.some((group) => from.groups.includes(group));
    const others = near.some(shares) && chance(0.93) ? near.filter(shares) : near;
    return {
      act: "send",
      as: caller(from),
      input: {
        to: others.length ? [...new Set([pick(others).id, ...(chance(0.4) ? [pick(others).id] : [])])] : [NEVER.peer],
        body: said(),
        ...(chance(0.3) ? { kind: pick(["note", "question", "answer", "status"]) } : {}),
        ...(chance(0.2) ? { priority: "high" } : {}),
        ...(chance(0.1) ? { intent: "steer" } : {}),
        ...(chance(0.15) ? { inReplyTo: await message(from.root) } : {}),
        ...(chance(0.1) ? { threadId: await message(from.root) } : {}),
        ...(chance(0.2)
          ? {
              artifactRefs: [
                { artifactId: pick(["art_1", "art_1", "hidden_1"]), ...(chance(0.5) ? { runId: from.root } : {}) },
              ],
            }
          : {}),
        idempotencyKey: `key_${chance(0.95) ? calls.length : 1}`,
      },
    };
  };
  const claims = () =>
    world.answers
      .flatMap(({ result }, at) => (result?.claimId ? [{ claimId: `<${at}.claim>`, as: calls[at].as }] : []))
      .slice(-2);
  const requests = {
    "peers.participants.list": async (root, runId) => ({ who: reading(root), params: { runId } }),
    "peers.messages.list": async (root, runId) => {
      const paged = world.answers.flatMap(({ result }, at) => (result?.nextCursor ? [at] : []));
      const next = paged.length && chance(0.5) ? pick(paged) : undefined;
      if (next !== undefined)
        return { who: calls[next].who, params: { ...calls[next].params, cursor: `<${next}.cursor>` } };
      return {
        who: reading(root),
        params: {
          runId,
          ...(chance(0.25) && people.length ? { participantId: pick(people).id } : {}),
          ...(chance(0.25) ? { state: pick(DELIVERY) } : {}),
          ...(chance(0.7) ? { limit: pick([1, 1, 1, 2, 3, 200, 0]) } : {}),
          ...(chance(0.05) ? { cursor: pick(["m1", "nonsense", ""]) } : {}),
        },
      };
    },
    "peers.messages.get": async (root, runId) => ({
      who: reading(root),
      params: { runId, messageId: await message(root) },
    }),
    "peers.messages.cancel": async (root, runId) => ({
      who: reading(root),
      params: { runId, messageId: await message(root) },
    }),
    "peers.join": async (root, runId) => ({
      who: acting(root),
      params: {
        runId,
        groups: pick([["team"], ["team"], ["team", "ops"], ["ops"], ["nobody-in-it"], ["team", "team"], []]),
      },
    }),
    "peers.send": async (root, runId) => {
      const own = people.find((one) => one.root === root && one.thread);
      const near = people.filter((one) => one.root === root && one !== own);
      const shares = (one) => !one.closed && one.groups.some((group) => own?.groups.includes(group));
      const there = near.some(shares) && chance(0.93) ? near.filter(shares) : near;
      const reply = chance(0.2);
      return {
        who: acting(root),
        params: {
          runId,
          to: there.length ? [...new Set([pick(there).id, ...(chance(0.3) ? [pick(there).id] : [])])] : [NEVER.peer],
          body: chance(0.96) ? said() : "",
          ...(chance(0.2) ? { kind: "question" } : {}),
          ...(chance(0.2) ? { priority: "high" } : {}),
          ...(reply ? { inReplyTo: await message(root) } : {}),
          ...(chance(0.1) ? { threadId: await message(root) } : {}),
        },
        ...(chance(0.12) ? { action: "act_1" } : {}),
      };
    },
    "peers.inbox": async (root, runId) => ({
      who: inbox(root),
      params: { runId, ...(chance(0.4) ? { maxMessages: pick([1, 2]) } : {}) },
    }),
    "peers.ack": async (root, runId) => ({
      who: inbox(root),
      params: { runId, messageIds: [...new Set([await message(root), ...(chance(0.4) ? [await message(root)] : [])])] },
    }),
  };
  /** The coordinators' participants, which steps may write to once they joined. */
  const joined = () => {
    for (const [at, { result }] of world.answers.entries()) {
      const { participant } = result ?? {};
      if (!participant || people.some((one) => one.id === participant.participantId)) continue;
      const root = ROOTS.find((id) => calls[at].params.runId.startsWith(id));
      const { participantId: id, generation, groups } = participant;
      people.push({ root, id, generation, groups, thread: PEER_CAST[calls[at].who].via.coordinator });
    }
  };
  /** The run a thread joined, and who acts as that thread or reads for it. */
  const threadsOwn = (method) => {
    const threads = people.filter((one) => one.thread && !one.closed);
    if (!threads.length || !["peers.send", "peers.inbox", "peers.ack"].includes(method) || chance(0.2)) return {};
    const { root, thread } = pick(threads);
    const who = {
      thr_a: method === "peers.send" ? "acting" : pick(["reading", "acting"]),
      thr_c: "second",
      thr_b: "theirs",
    }[thread];
    return { root, who };
  };
  /** A run whose steps have written to each other. */
  const talkative = async () => {
    const roots = [];
    for (const root of new Set(ROOTS)) if ((await messagesOf(root)).length) roots.push(root);
    return roots.length ? { root: pick(roots) } : {};
  };
  const request = async () => {
    const method = weighed([
      [9, "peers.participants.list"],
      [14, "peers.messages.list"],
      [9, "peers.messages.get"],
      [7, "peers.messages.cancel"],
      [people.some((one) => one.thread) ? 5 : 12, "peers.join"],
      [9, "peers.send"],
      [9, "peers.inbox"],
      [5, "peers.ack"],
    ]);
    const { root = people.length && chance(0.7) ? pick(people).root : pick(ROOTS), ...as } =
      ["peers.messages.get", "peers.messages.cancel"].includes(method) && chance(0.9)
        ? await talkative()
        : threadsOwn(method);
    const runId = chance(0.94) ? pick(treeOf(root)) : pick([...Object.keys(RUNS), "run_gone", ""]);
    const { action = `act_${calls.length}`, ...asked } = await requests[method](root, runId);
    return {
      method,
      action,
      ...asked,
      ...as,
      ...(chance(0.05) ? { on: "reader" } : {}),
      ...(chance(0.05) ? { bare: true } : {}),
    };
  };
  const act = async () => {
    const steps = people.filter((one) => !one.thread);
    const claimed = claims();
    const what =
      steps.length < 3
        ? "register"
        : weighed([
            [steps.length < 7 ? 14 : 2, "register"],
            [3, "advance"],
            [2, "close"],
            [30, "send"],
            [9, "claim"],
            [claimed.length ? 9 : 0, "confirm"],
            [claimed.length ? 4 : 0, "release"],
            [2, "sweep"],
            [4, "presence"],
            [2, "run"],
            [6, "break"],
          ]);
    const waiting = [];
    for (const one of steps)
      for (const { deliveries } of await messagesOf(one.root))
        if (deliveries[one.id]?.state === "pending") waiting.push(one);
    const one = pick(what === "claim" && waiting.length ? waiting : steps);
    const scopeId = peerRunScopeId(chance(0.9) ? pick(ROOTS) : "run_nowhere");
    switch (what) {
      case "register":
        return register();
      case "send":
        return send();
      case "advance": {
        const { root, id, step } = one;
        const attempt = { stepRunId: `${step}_again` };
        return {
          act: "advance",
          input: { scopeId: peerRunScopeId(root), participantId: id, attempt, deliveryMode: "tools" },
        };
      }
      case "close": {
        const { root, id } = pick(people);
        const reason = pick(["step-completed", "step-failed", "run-ended"]);
        return { act: "close", input: { scopeId: peerRunScopeId(root), participantId: id, reason } };
      }
      case "claim":
        return { act: "claim", as: caller(one), max: pick([1, 5]) };
      case "confirm":
        return { act: "confirm", ...pick(claimed) };
      case "release":
        return { act: "release", ...pick(claimed), options: { mayHaveReached: chance(0.5) } };
      case "sweep":
        return { act: "sweep", scopeId };
      case "presence":
        return { act: "presence", scopeId, seq: int(20) };
      case "run":
        return pick([
          { act: "run", runId: "run_late", facts: { workflowId: "ship", startedBy: "casey" } },
          { act: "run", runId: "run_late", facts: { unknown: true } },
        ]);
      case "break": {
        const method = pick([
          "participants",
          "participants",
          "messages",
          "message",
          "message",
          "cancel",
          "confirm",
          "claim",
          "discover",
        ]);
        const error = pick([
          { message: "journal unreadable" },
          { code: "PEER_STATE", message: "it moved", details: { seq: 3 } },
        ]);
        return { act: "break", fault: { method, ...(method === "message" && chance(0.5) ? {} : { error }) } };
      }
    }
  };
  while (calls.length < length) {
    const after =
      1 +
      weighed([
        [12, int(9)],
        [6, int(9 * SECOND)],
        [1, int(HOUR)],
        [0.3, int(2 * DAY)],
      ]);
    const call = { after, ...(people.length < 3 || chance(0.42) ? await act() : await request()) };
    calls.push(call);
    await world.play(call);
    const { result } = world.answers.at(-1);
    if (call.act === "register" && result && !people.some((one) => one.id === result.participantId))
      people.push({
        root: call.input.scope.rootRunId,
        run: call.input.binding.runId,
        step: call.input.binding.delegationId,
        label: call.input.label,
        groups: call.input.groups,
        input: call.input,
        id: result.participantId,
        generation: result.generation,
      });
    for (const one of people) {
      if (one.id !== (call.input?.participantId ?? result?.participantId)) continue;
      one.generation = result?.generation ?? one.generation;
      one.closed ||= call.act === "close" && result !== undefined;
    }
    joined();
  }
  return { ...options, calls };
}

// ----------------------------------------------------------------------------------------- memory

const WORKSPACE = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const REPO = "github.com/acme/widgets";
const SECRET = "canary-secret-value-1397";
const MEMORY_GRANTS = ["memory.read", "memory.write"];
const ALL = { workflows: "*", runs: "all" };
/** Who has which credential. Only an unrestricted owner's makes its caller a person. */
const MEMORY_CAST = {
  owner: { issue: { principal: "laptop", preset: "owner" } },
  second: { issue: { principal: "laptop", preset: "owner" }, transport: "socket" },
  // The same person's credential for an agent, others who may read or write, and those who may not.
  bounded: { issue: { principal: "laptop", permissions: MEMORY_GRANTS, scope: ALL } },
  reader: { issue: { principal: "reader", permissions: MEMORY_GRANTS, scope: ALL } },
  viewer: { issue: { principal: "viewer", preset: "viewer" } },
  client: { issue: { principal: "bot", preset: "client" } },
  local: { id: "local-unauthenticated", permissions: MEMORY_GRANTS },
  nobody: { id: "nobody", permissions: MEMORY_GRANTS, nobody: true },
};

/** A daemon that keeps project memory, with real credentials. */
class MemoryWorld extends World {
  static async open(input) {
    const world = new MemoryWorld(input.cast);
    const { clock } = world;
    Object.assign(world, input, { repo: input.repo ? REPO : undefined, faults: [], principals: {} });
    world.credentials = new CredentialStore({ now: () => new Date(world.at) });
    for (const [who, { issue, ...cast }] of Object.entries(input.cast)) {
      world.principals[who] = issue ? undefined : principalOfCast(cast);
      if (!issue) continue;
      const { credential } = await world.credentials.issue(issue);
      world.principals[who] = world.credentials.current(credential.id).principal;
    }
    world.dir = await mkdtemp(join(tmpdir(), "orrery-walk-"));
    const stores = memoryStores(clock);
    world.journal = stores.memory;
    for (const [who, runId] of [
      ["owner", "run_owner"],
      ["reader", "run_reader"],
      ["local", "run_local"],
    ]) {
      const run = { workflowId: "wf", workflowVersion: "1", vars: {} };
      await stores.execution.putInputs({ runId, ...run, sensitiveNames: [], secrets: [] });
      const payload = { ...run, workspace: { hostId: "local", cwd: "/w" }, actor: world.actorOf(who) };
      await stores.events.append({ type: "run.created", runId, payload });
    }
    const usage = breaking(stores.memory.usage, world.faults);
    const journal = breaking(stores.memory, world.faults);
    world.service = new MemoryService({
      journal: new Proxy(journal, { get: (_, name) => (name === "usage" ? usage : journal[name]) }),
      events: stores.events,
      execution: stores.execution,
      workspace: WORKSPACE,
      people: memoryPeople(input.loopback ? undefined : world.credentials),
      repo: () => world.repo,
      clock,
      ...(input.home ? { home: () => openUserMemoryHome(join(world.dir, "home"), "local-owner", { clock }) } : {}),
    });
    const model = memoryModel({
      service: world.service,
      workspace: WORKSPACE,
      repo: () => world.repo,
      now: () => clock.isoNow(),
      ...(input.secrets ? { secrets: () => input.secrets } : {}),
      ...(input.promotion ? { promotion: () => input.promotion } : {}),
    });
    world.main = world.guard(only(methodsFor({ memory: model, control: {} }), "memory."));
    world.readerTables = world.guard(only(methodsFor({ memory: model }), "memory."));
    for (const who of Object.keys(input.cast))
      model
        .changesFor(() => (input.cast[who].nobody ? undefined : world.actorOf(who)))
        .onChange((change) => {
          world.now.told.push([who, change]);
        });
    return world;
  }

  principalOf(who) {
    return this.principals[who];
  }

  actorOf(who) {
    const { id, credentialId } = this.principals[who];
    return { principalId: id, ...(credentialId ? { credentialId } : {}) };
  }

  async close() {
    this.service.close();
    await rm(this.dir, { recursive: true, force: true });
  }

  /** And who of those that hear of a change may be told. */
  async settle() {
    const { told } = this.now;
    for (const line of told) {
      const allowed = this.main.authorizer.allowsNotification(this.principals[line[0]], "memory.changed", line[1]);
      line.push(await allowed);
    }
  }

  async perform({ act, ...call }) {
    const place = { workspace: WORKSPACE, ...(this.repo ? { repo: this.repo } : {}) };
    switch (act) {
      case "propose":
        return { entry: await this.service.proposeFromRun(call.run, "claude-code", place, call.note) };
      case "brief":
        return void (await this.service.briefForRun(call.run, place, { allowPrivate: true }));
      // What another process, or the consolidation, journals.
      case "journal":
        return void (await this.journal.append(WORKSPACE, call.event));
      case "revoke":
        return this.credentials.revoke(this.principals[call.who].credentialId);
      case "repo":
        this.repo = call.repo ?? undefined;
        return;
      case "break":
        this.faults.push(call.fault);
        return;
    }
    throw new Error(`no act ${act}`);
  }

  async end() {
    this.faults.length = 0;
    this.now = { told: [], log: [] };
    const all = {};
    for (const who of ["owner", "reader", "local"])
      all[who] = [
        await this.request({ who, method: "memory.list", params: {} }, 0),
        await this.request({ who, method: "memory.digest", params: {} }, 0),
      ];
    return all;
  }
}

/**
 * `value` with each object's keys in order, but for an error's details. An entry's own order differs: here it is
 * how the entry came about, in the Rust daemon it is the schema's.
 */
function inOrder(value) {
  if (Array.isArray(value)) return value.map(inOrder);
  if (value === null || typeof value !== "object") return value;
  const keys = Object.keys(value).sort();
  return Object.fromEntries(keys.map((key) => [key, key === "details" ? value[key] : inOrder(value[key])]));
}

/** A credential's id is random. */
const credentialless = (world, value) => {
  let text = JSON.stringify(value);
  for (const [who, { credentialId }] of Object.entries(world.principals))
    if (credentialId) text = text.replaceAll(`"${credentialId}"`, `"(${who}'s)"`);
  return JSON.parse(text);
};

const NOTES = [
  "Use pnpm, not npm",
  "Run the unit tests before every commit",
  "Écris les messages de commit en français",
  "Release notes go under docs/releases 🚀",
  `Deploy with ${SECRET} from the vault`,
];
const MEMORY_KINDS = ["preference", "convention", "lesson", "person", "rationale", "context"];

async function memoryCalls(choose, options, length) {
  const { pick, chance, int, weighed } = choose;
  const world = await MemoryWorld.open({ cast: MEMORY_CAST, ...options });
  const calls = [];
  const entries = async () => Object.values((await world.journal.state(WORKSPACE)).entries);
  const placeOf = (id) => {
    const at = world.answers.findIndex(({ result }) => result?.entry?.id === id);
    return at < 0 ? NEVER.entry : `<${at}.entry>`;
  };
  const target = async (wanted = () => true) => {
    // One that lives in the home, or that is forgotten, is found among the answers.
    const answered = world.answers.flatMap(({ result }, at) => (result?.entry ? [`<${at}.entry>`] : []));
    if (chance(0.2) && answered.length) return pick(answered);
    const all = await entries();
    const right = all.filter(wanted);
    if (all.length === 0) return NEVER.entry;
    const { id, copyOf } = pick(right.length && chance(0.9) ? right : all);
    // What was copied is only of interest while it is there.
    return copyOf && chance(0.5) ? placeOf(copyOf) : copyOf ? id : placeOf(id);
  };
  const some = (share, key, value) => (chance(share) ? { [key]: value() } : {});
  const text = () => (chance(0.05) ? pick(["", "   "]) : chance(0.8) ? `${pick(NOTES)} ${int(30)}` : pick(NOTES));
  const topic = () => (chance(0.94) ? pick(["package-manager", "tests"]) : pick(["Not Kebab", ""]));
  const note = () => ({
    kind: pick(MEMORY_KINDS),
    text: text(),
    ...some(0.3, "why", text),
    ...some(0.4, "topic", topic),
  });
  const write = () => ({
    ...note(),
    ...some(0.6, "owner", () => pick(["user", "user", "shared"])),
    ...some(0.6, "place", () => pick(["project", "repo", "everywhere"])),
    ...some(0.4, "visibility", () => pick(["private", "shareable"])),
  });
  const writer = () =>
    weighed([
      [options.loopback ? 1 : 18, "owner"],
      [2, "second"],
      [1.5, "bounded"],
      [1.5, "reader"],
      [0.6, "viewer"],
      [0.5, "client"],
      [options.loopback ? 20 : 1, "local"],
      [0.5, "nobody"],
    ]);
  const active = ({ status }) => status === "active";
  const proposed = ({ status }) => status === "proposed";
  const time = () => new Date(world.at + pick([-20, -3, -1, 0, 1]) * DAY + 1).toISOString();
  const requests = {
    "memory.add": async () => write(),
    "memory.supersede": async () => {
      const id = await target((entry) => entry.status !== "superseded");
      const old = (await entries()).find((entry) => placeOf(entry.id) === id);
      const kept = old && chance(0.8) ? { owner: old.owner.kind, place: old.place.kind } : {};
      return { id, ...write(), ...kept };
    },
    "memory.list": async () =>
      some(0.5, "status", () => pick([["active"], ["proposed", "active"], ["superseded"], []])),
    "memory.get": async () => ({ id: await target() }),
    "memory.pin": async () => ({
      id: await target((entry) => active(entry) && entry.level !== "L3"),
      ...some(0.4, "reason", text),
    }),
    "memory.unpin": async () => ({ id: await target((entry) => entry.level === "L3"), ...some(0.4, "reason", text) }),
    "memory.forget": async () => {
      const home = world.answers.flatMap(({ result }, at) =>
        result?.entry?.owner.kind === "user" && result.entry.place.kind === "everywhere" ? [`<${at}.entry>`] : [],
      );
      return { id: home.length && chance(0.4) ? pick(home) : await target() };
    },
    "memory.digest": async () => ({ ...some(0.3, "since", time), ...some(0.2, "until", time) }),
    "memory.accept": async () => ({ id: await target(proposed), ...some(0.4, "text", text) }),
    "memory.reject": async () => ({ id: await target(proposed) }),
    "memory.undo": async () => {
      const admitted = calls.flatMap(({ event }, at) =>
        event?.type === "memory.activated" && !world.answers[at].error ? [event.payload.entryId] : [],
      );
      return { id: admitted.length && chance(0.7) ? pick(admitted) : await target(active) };
    },
    "memory.declinePin": async () => ({ id: await target((entry) => active(entry) && entry.level === "L1") }),
  };
  const request = async () => {
    const method = weighed([
      [14, "memory.add"],
      [5, "memory.supersede"],
      [5, "memory.list"],
      [6, "memory.get"],
      [7, "memory.pin"],
      [4, "memory.unpin"],
      [5, "memory.forget"],
      [8, "memory.digest"],
      [6, "memory.accept"],
      [3, "memory.reject"],
      [4, "memory.undo"],
      [4, "memory.declinePin"],
    ]);
    return {
      who: writer(),
      method,
      params: await requests[method](),
      ...(chance(0.04) ? { on: "reader" } : {}),
      ...(chance(0.06) ? { bare: true } : {}),
    };
  };
  const origin = { kind: "policy", policy: "admission-v1", runId: "run_2" };
  /** An entry that some build of the daemon copied from another. */
  const copied = async () => {
    const at = new Date(world.at).toISOString();
    const all = (await entries()).filter(active);
    const { id, owner } = all.length ? pick(all) : { id: "", owner: { kind: "shared" } };
    return {
      id: `mem_01KD${"0".repeat(19)}${100 + calls.length}`,
      ...note(),
      text: "A copy",
      topic: "tests",
      why: "It was asked for",
      owner,
      place: { kind: "project", workspace: WORKSPACE },
      sources: [{ kind: "run", ref: "run_1" }],
      trust: "inferred",
      level: "L1",
      status: "active",
      visibility: "private",
      validFrom: at,
      supersedes: [],
      copyOf: placeOf(id),
      copies: [],
      origin,
      createdAt: at,
      updatedAt: at,
    };
  };
  const act = async () => {
    const what = weighed([
      [8, "propose"],
      [5, "brief"],
      [12, "journal"],
      [0.6, "revoke"],
      [2, "repo"],
      [4, "break"],
    ]);
    const run = pick(["run_owner", "run_owner", "run_owner", "run_local", "run_reader", "run_missing"]);
    if (what === "propose") return { act: "propose", run, note: { ...note(), text: pick(NOTES), topic: "tests" } };
    if (what === "brief") return { act: "brief", run };
    if (what === "revoke") return { act: "revoke", who: pick(["owner", "second", "reader"]) };
    if (what === "repo") return { act: "repo", repo: pick([REPO, REPO, null]) };
    if (what === "break") {
      const method = pick(["append", "state", "purge", "read", "declines", "decline"]);
      return {
        act: "break",
        fault: {
          method,
          error: pick([{ message: "the disk is full" }, { code: "RETRY_CONFLICT", message: "it kept moving" }]),
        },
      };
    }
    const [type, payload] = pick([
      ["memory.activated", { entryId: await target(proposed) }],
      ["memory.activated", { entryId: await target(proposed) }],
      ["memory.confirmed", { entryId: await target(active) }],
      ["memory.confirmed", { entryId: await target(active) }],
      ["memory.held", { entryId: await target(proposed), gate: "house-rules", failed: false }],
      ["memory.held", { entryId: await target(proposed), gate: "house-rules", failed: true, failure: "timeout" }],
      ["memory.marked-stale", { entryId: await target(active), reason: "its file changed" }],
      ["memory.added", { entry: await copied() }],
    ]);
    return { act: "journal", event: { type, origin, payload } };
  };
  try {
    const next = [];
    while (calls.length < length) {
      const after =
        1 +
        weighed([
          [8, int(9)],
          [5, int(HOUR)],
          [3, int(DAY)],
          [1, int(20 * DAY)],
        ]);
      const call = { after, ...(next.shift() ?? (calls.length > 4 && chance(0.35) ? await act() : await request())) };
      calls.push(call);
      await world.play(call);
      // What seldom happens by itself: a note of the home is forgotten, one that the policy admitted is undone,
      // one that the digest says to pin is not.
      const { result, error } = world.answers.at(-1);
      const { owner, place } = result?.entry ?? {};
      if (owner?.kind === "user" && place.kind === "everywhere" && chance(0.5))
        next.push({ who: writer(), method: "memory.forget", params: { id: `<${calls.length - 1}.entry>` } });
      if (call.event?.type === "memory.activated" && !error && chance(0.3))
        next.push({ who: writer(), method: "memory.undo", params: { id: call.event.payload.entryId } });
      if (result?.suggestions?.length && chance(0.5))
        next.push({
          who: writer(),
          method: "memory.declinePin",
          params: { id: placeOf(pick(result.suggestions).entry.id) },
        });
    }
  } finally {
    await world.close();
  }
  return { cast: MEMORY_CAST, ...options, calls };
}

export default {
  views: {
    run: playViews,
    async *cases({ random }) {
      const choose = chooser(random);
      for (let i = 0; i < times(6); i++) {
        const quotas = choose.pick([{}, { views: 5 }, { drafts: 2 }, { views: 6, drafts: 3, draftDays: 1 }]);
        const options = { quotas, callsPerMinute: choose.pick([60, 2]), reads: choose.pick(READ_ANSWERS) };
        yield { name: `a walk ${i + 1}`, input: await viewCalls(choose, options, 60) };
      }
      for (const [most, calls] of Object.entries(fullViews()))
        yield {
          name: `a view with the most ${most}`,
          input: { cast: CAST, quotas: {}, callsPerMinute: 60, reads: READ_ANSWERS[0], calls },
        };
    },
  },
  peers: {
    run: ({ calls, ...options }) =>
      flagged(async () => {
        const world = new PeerWorld(options);
        const played = [];
        for (const call of calls) played.push(await world.play(call));
        return numbered({ played, end: await world.end() });
      }),
    async *cases({ random }) {
      const choose = chooser(random);
      for (let i = 0; i < times(4); i++) {
        const options = {
          cast: PEER_CAST,
          runs: RUNS,
          threads: THREADS,
          limits: choose.pick([{}, { mailboxDepth: 3, maxFanOut: 1, ttlMs: 60_000 }]),
          groupBounds: choose.pick([{}, { team: 4 }]),
          ...(choose.chance(0.5) ? { maxCachedRoots: 1 } : {}),
        };
        yield { name: `a walk ${i + 1}`, input: await flagged(() => peerCalls(choose, options, 70)) };
      }
    },
  },
  memory: {
    run: ({ calls, ...options }) =>
      flagged(async () => {
        const world = await MemoryWorld.open(options);
        try {
          const played = [];
          for (const call of calls) played.push(await world.play(call));
          return numbered(credentialless(world, inOrder({ played, end: await world.end() })));
        } finally {
          await world.close();
        }
      }),
    async *cases({ random }) {
      const choose = chooser(random);
      for (let i = 0; i < times(8); i++) {
        const pins = {
          pinKinds: i % 3 === 2 ? [] : MEMORY_KINDS.slice(0, 3),
          pinConfirmations: 1,
          pinReads: 1,
          fadeDays: 7,
        };
        const options = {
          loopback: i % 5 === 4,
          home: i % 3 < 2,
          repo: i % 4 > 0,
          ...(choose.chance(0.8) ? { secrets: [SECRET, "", 8443] } : {}),
          ...(choose.chance(0.8) ? { promotion: pins } : {}),
        };
        yield { name: `a walk ${i + 1}`, input: await flagged(() => memoryCalls(choose, options, 50)) };
      }
    },
  },
};
