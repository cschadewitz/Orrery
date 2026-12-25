// The TypeScript daemon over the store of world.mjs: the answers, the audit records and the reads of the
// store that a call makes, with everything that is of this process or this machine settled.
import { hostname, tmpdir } from "node:os";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { createRequire } from "node:module";
import { AgentRegistry } from "@orrery/agents";
import { FakeClock, HostSpecSchema, TemplateRegistry, WorkflowRegistry, sha256, silentLogger } from "@orrery/core";
import { AgentModel, ConfigModel, ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, runLeaseResource } from "@orrery/engine";
import { BaseEventStore, memoryStores } from "@orrery/store";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  orchestratorResolver,
} from "../../../packages/daemon/src/auth/index.js";
import { CALLERS, START, world } from "./world.mjs";

const { WebSocket } = createRequire(new URL("../../../packages/daemon/package.json", import.meta.url))("ws");

export const WORLD = await world();

/** The recorded logs, and one letter for each thing asked of them, by run. */
export class Watched extends BaseEventStore {
  runs = new Map();
  asked = new Map();
  /** How much was asked of it so far. */
  count = 0;
  /** Called at each read with the run and the letter, for what happens while a list is read. */
  during = () => undefined;

  constructor(clock, events) {
    super(clock);
    for (const event of events) {
      const log = this.runs.get(event.runId) ?? [];
      log.push(event);
      this.runs.set(event.runId, log);
    }
  }
  async write(runId, build) {
    const log = this.runs.get(runId) ?? [];
    const event = { ...build(log.length), id: `evt-${runId}-${log.length}` };
    log.push(event);
    this.runs.set(runId, log);
    return event;
  }
  note(runId, letter) {
    this.count++;
    this.asked.set(runId, (this.asked.get(runId) ?? "") + letter);
    this.during(runId, letter);
  }
  log(runId) {
    return [...(this.runs.get(runId) ?? [])];
  }
  async read(runId) {
    this.note(runId, "a");
    return this.log(runId);
  }
  async readTypes(runId, types) {
    this.note(runId, "t");
    return this.log(runId).filter((event) => types.includes(event.type));
  }
  async readRange(runId, range = {}) {
    const first = range.limit === 1 && Object.values(range).filter((value) => value !== undefined).length === 1;
    this.note(runId, first ? "f" : "r");
    return BaseEventStore.prototype.readRange.call({ read: async (id) => this.log(id) }, runId, range);
  }
  async lastSeq(runId) {
    this.note(runId, "l");
    return this.log(runId).at(-1)?.seq;
  }
  async listRuns() {
    this.note("*", "i");
    return [...this.runs.keys()];
  }
  /** What was asked since the last time: `f`irst lines, `a`ll of a log, `t`ypes, `r`anges, `l`ast seqs. */
  take() {
    const asked = {};
    for (const [runId, all] of [...this.asked].sort(([a], [b]) => (a < b ? -1 : 1))) {
      const letters = [...all].sort().join("");
      // A crowd is told by how many of it were asked the same.
      if (!runId.startsWith("run-hidden-")) asked[runId] = letters;
      else asked[`run-hidden ${letters}`] = (asked[`run-hidden ${letters}`] ?? 0) + 1;
    }
    this.asked.clear();
    return asked;
  }
}

export const CONFIG = `version: 1
hosts:
  - { id: local, type: local }
agents:
  - { id: claude, type: acp, host: local, command: claude-agent, env: { TOKEN_NAME: private-looking } }
`;

/** Stands for the engine's generations: the saved file is in force once it was applied. */
class Generations {
  count = 1;
  listeners = new Set();
  constructor(note) {
    this.note = note;
  }
  effectiveConfig() {
    this.note("e");
    return this.config;
  }
  status(raw, revision) {
    this.note("s");
    return {
      savedRevision: revision,
      activeRevision: this.revision,
      activeGeneration: `11111111-1111-4111-8111-${String(this.count).padStart(12, "0")}`,
      state: raw === undefined ? "invalid" : revision === this.revision ? "active" : "pending",
      restartRequired: [],
    };
  }
  async apply(raw, revision, _expectedGeneration, validateOnly, recheck) {
    this.note("a");
    const answer = (outcome) => ({ outcome, status: this.status(raw, revision), validation: { errors: [] } });
    if (raw === undefined) return answer("invalid");
    await recheck();
    if (validateOnly) return answer("validated");
    this.note("p");
    await recheck();
    Object.assign(this, { count: this.count + 1, config: raw, revision });
    for (const listener of this.listeners) listener(this.status(raw, revision), [{ id: "tiny", version: "2" }]);
    return answer("applied");
  }
  onChange(listener) {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  validationContext() {
    return {};
  }
}

/** Every file below a folder by its path, but for the locks. */
const tree = (root) =>
  Object.fromEntries(
    readdirSync(root, { recursive: true, withFileTypes: true })
      .filter((entry) => entry.isFile() && !entry.name.endsWith(".lock"))
      .map((entry) => join(entry.parentPath, entry.name))
      .sort()
      .map((path) => [relative(root, path), readFileSync(path, "utf8")]),
  );

/** A daemon of its own over a store of its own, and one caller of it. */
export async function open(callerName, options = {}) {
  const world = options.world ?? WORLD;
  const clock = new FakeClock(START);
  const events = new Watched(clock, world.events);
  const stores = { ...memoryStores(clock), events };
  for (const request of world.requests) await stores.requests.put(request);
  for (const item of world.workItems) await stores.workItems.put(item);
  for (const { artifact, body } of world.artifacts) await stores.artifacts.put(artifact, Buffer.from(body, "base64"));
  for (const claim of world.claims) await stores.claims.claim(claim);
  for (const definition of world.stored) await stores.workflows.put(definition);
  for (const { runId, holder, ttlMs, at } of world.leases) {
    clock.advance(at - clock.now());
    await stores.leases.acquire({ resource: runLeaseResource(runId), holder, ttlMs });
  }
  clock.advance(world.now - clock.now());
  const agents = AgentRegistry.fromConfig({ hosts: world.hosts, agents: world.agents, roles: {} }, { clock });
  const workflows = new WorkflowRegistry();
  for (const definition of world.workflows) workflows.register(definition);
  const orchestrator = new Orchestrator({
    stores,
    clock,
    agents,
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    logger: silentLogger,
    lease: { holder: "holder-daemon" },
  });
  orchestrator.sessionFactory = async () => {
    throw new Error("this test opens no agent");
  };
  const configDir = mkdtempSync(join(tmpdir(), "orrery-reads-"));
  for (const [path, text] of Object.entries(options.workspace ?? { "orrery.config.yaml": CONFIG })) {
    mkdirSync(dirname(join(configDir, path)), { recursive: true });
    writeFileSync(join(configDir, path), text);
  }
  const ownership = new OwnershipStore();
  for (const [runId, owner] of Object.entries(world.ownership)) ownership.record(runId, owner);
  const credentials = new CredentialStore({ now: () => new Date(clock.now()) });
  const audit = new MemoryAuditSink();
  const callers = { ...CALLERS, ...options.callers };
  const caller = callers[callerName];
  const issued = await credentials.issue(caller);
  const reads = new ReadModel({ orchestrator });
  // A workspace of a case's own has generations too.
  const generations = options.workspace && new Generations((letter) => events.note("generations", letter));
  const config = new ConfigModel({ configDir, clock, ...(generations ? { generations } : {}) });
  if (generations) {
    const { parsed, revision } = await config.read("config");
    Object.assign(generations, { config: parsed, revision });
  }
  let box = world.box;
  let held;
  const daemon = await startDaemon({
    orreryVersion: "0.1.0-test",
    capabilities: ["runs.read", "runs.subscribe", "runs.control"],
    storeDir: "/srv/store",
    identity: { workspaceId: "workspace-1", instanceId: "instance-1" },
    reads,
    agents: new AgentModel({ orchestrator, reads }),
    config,
    ...(options.control ? { control: new ControlModel({ orchestrator, reads, config }) } : {}),
    source: orchestrator,
    secretsSource: () => ({
      secrets: () => ({
        key: { host: "box", provider: "file", path: "/etc/orrery/key" },
        other: { host: "box", provider: "env", name: "ORRERY_OTHER" },
      }),
      hasHost: (id) => id === "box",
      host: () => ({
        id: "box",
        spec: box,
        // A look at the host.
        execStatus: async () => {
          events.note("box", "x");
          await held;
          return 0;
        },
      }),
    }),
    auth: options.auth?.(audit) ?? {
      mode: "token",
      credentials,
      ownership,
      resolver: orchestratorResolver(orchestrator),
      audit,
      // No connection is looked at again by itself, unless that is what is asked for.
      revalidateMs: options.revalidateMs ?? 600_000,
    },
  });

  const others = new Map();
  const subscriptions = [];
  const settle = (value, key) => {
    if (Array.isArray(value)) return value.map((entry) => settle(entry));
    if (value && typeof value === "object")
      return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, settle(entry, key)]));
    if (key === "pid" || key === "processId") return 0;
    if (typeof value !== "string") return value;
    // Some answers are timed by the machine's clock, whatever clock the store is on.
    if (/^\d{4}-[-\d]+T[\d:.]+Z$/.test(value) && Math.abs(Date.now() - Date.parse(value)) < 60_000) return "<now>";
    if (value === hostname()) return "<host>";
    // Counted by the process, over all its daemons.
    if (/^sub-\d+$/.test(value)) {
      if (!subscriptions.includes(value)) subscriptions.push(value);
      return `<subscription ${subscriptions.indexOf(value) + 1}>`;
    }
    let text = value.replaceAll(configDir, "<dir>").replaceAll(issued.credential.id, "<credential>");
    for (const [name, { credential }] of others) text = text.replaceAll(credential.id, `<credential of ${name}>`);
    return text;
  };
  let told = 0;
  /** Each audit record in a line, without what the case says already: who called what. */
  const records = (method) =>
    audit.records.slice(told, (told = audit.records.length)).map((record) => {
      const {
        at: _at,
        event,
        transport,
        actor,
        operation,
        target,
        outcome,
        code,
        reason,
        remote,
        ...rest
      } = settle(record);
      const by =
        actor?.principal === caller.principal && actor.credential === "<credential>" && actor.kind === "credential";
      return [
        event,
        outcome,
        code,
        reason,
        ...(target ? [JSON.stringify(target)] : []),
        ...(operation === method ? [] : [`operation ${operation}`]),
        ...(by ? [] : [`by ${JSON.stringify(actor)}`]),
        ...(transport === "http" && remote === "127.0.0.1" ? [] : [`${transport} ${remote}`]),
        ...(Object.keys(rest).length ? [JSON.stringify(rest)] : []),
      ].join(" ");
    });

  /** The body of one answer, and its status when that is not 200. */
  const post = async (method, params, as) => {
    // The token of another caller, or what is no token of this daemon's.
    const token = as === undefined ? issued.token : as === "nobody" ? undefined : (others.get(as)?.token ?? as);
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    const { kind, id, ok, ...answer } = settle(await response.json());
    if (kind !== "response" || ok !== "result" in answer) throw new Error("not a response");
    if (id !== 1) answer.id = id;
    if (response.status !== 200) answer.status = response.status;
    return answer;
  };
  /** The same, with what the call left in the audit log and asked of the store. */
  const call = async (method, params, as) => {
    events.take();
    const answer = await post(method, params, as);
    const read = events.take();
    const audited = records(method);
    return { ...answer, ...(audited.length ? { audited } : {}), ...(Object.keys(read).length ? { read } : {}) };
  };
  /** Something that happens beside the calls. What it does to the store is done by the time this returns. */
  const happen = ({ forget, record, append, define, rebind, sidecar, revoke, end, advance }) => {
    let announced;
    if (forget) ownership.forget(...forget);
    if (record) ownership.record(...record);
    if (append) void stores.events.append(append);
    if (define) void stores.workflows.put(define);
    if (rebind) box = HostSpecSchema.parse({ ...box, host: rebind });
    // A standing answer of an agent's, which is written beside the configuration.
    if (sidecar) {
      writeFileSync(join(configDir, "orrery.permissions.json"), sidecar);
      announced = config.announce("permissions");
    }
    if (revoke) void credentials.revoke(issued.credential.id);
    if (end) void credentials.revoke(others.get(end).credential.id);
    if (advance) clock.advance(advance);
    return announced;
  };
  /** Does each of these once, in turn, at the first read of this run by this letter. */
  const arrange = (waiting) => {
    events.during = (runId, letter) => {
      if (waiting[0]?.at[0] === runId && waiting[0].at[1] === letter) happen(waiting.shift());
    };
    return waiting;
  };
  /** Has every look at the host wait until the returned function is called. */
  const hold = () => {
    let release;
    held = new Promise((resolve) => (release = resolve));
    return release;
  };
  const issue = async (name, ttlMs) => {
    others.set(name, await credentials.issue({ ...callers[name], ttlMs }));
  };
  /** A connection of a caller's: what it hears, and how it ended. */
  const connect = async (as) => {
    const token = as === undefined ? issued.token : others.get(as).token;
    const socket = new WebSocket(daemon.socketUrl, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    const heard = [];
    let closed;
    let told = false;
    let last = 0;
    let pinged = () => undefined;
    const waiting = new Map();
    socket.on("pong", () => pinged());
    socket.on("message", (bytes) => {
      const { kind, id, ok: _ok, ...message } = settle(JSON.parse(bytes.toString("utf8")));
      if (kind === "notification") return heard.push([message.method, message.params]);
      waiting.get(id)?.(message);
      waiting.delete(id);
    });
    socket.on("close", (code, reason) => {
      closed = [code, reason.toString("utf8")];
      for (const answer of waiting.values()) answer(undefined);
      pinged();
    });
    await new Promise((resolve, reject) => socket.once("open", resolve).once("error", reject));
    return {
      /** The body of the answer, or nothing when the connection ended instead. */
      ask: (method, params) =>
        new Promise((resolve) => {
          if (closed) return resolve(undefined);
          waiting.set(++last, resolve);
          const text = JSON.stringify({ kind: "request", id: last, method, params });
          socket.send(text.replace(/<subscription (\d+)>/, (_, count) => subscriptions[count - 1] ?? "sub-none"));
        }),
      /** Waits until all that was sent before this has come, by a ping that is answered behind it. */
      flushed: () =>
        new Promise((resolve) => {
          if (socket.readyState !== WebSocket.OPEN) return resolve();
          pinged = resolve;
          socket.ping();
        }),
      /** How many notifications wait to be told. */
      waiting: () => heard.length,
      /** The notifications since the last time, each as its method and params. */
      heard: () => heard.splice(0),
      /** The code and the reason of the end, told once. */
      ended: () => {
        if (told || !closed) return undefined;
        told = true;
        return closed;
      },
    };
  };
  let crowded = 0;
  /** So many runs that none of the callers owns, the first ten with an artifact. */
  const crowd = async (count) => {
    for (; crowded < count; crowded++) {
      const runId = `run-hidden-${String(crowded).padStart(3, "0")}`;
      const workflow = { workflowId: crowded % 2 ? "other" : "gated", workflowVersion: "1" };
      const workspace = { hostId: "local", cwd: "/work/orrery" };
      await stores.events.append({ type: "run.created", runId, payload: { ...workflow, workspace, vars: {} } });
      if (crowded >= 10) continue;
      const { artifact } = WORLD.artifacts[0];
      const id = `art-hidden-${crowded}`;
      await stores.artifacts.put(
        // By its own hash: the store in memory keeps one body for each, and takes the caller's word for it.
        { ...artifact, id, contentHash: sha256("hidden"), producedBy: { ...artifact.producedBy, runId } },
        Buffer.from("hidden"),
      );
    }
  };
  /** What is in the folder of the configuration. */
  const files = () => settle(tree(configDir));
  const close = async () => {
    await daemon.close();
    rmSync(configDir, { recursive: true, force: true });
  };
  return { post, call, happen, arrange, hold, issue, connect, crowd, files, close, events, records };
}
