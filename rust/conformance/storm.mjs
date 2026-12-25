#!/usr/bin/env node
/**
 * Many clients at once, each asking what a seed makes up from the protocol's schemas and from what it was told
 * before, while runs start, ask, are answered and end. A daemon must answer every request, must not panic, and
 * must stop when it is told to. What it answers INTERNAL to is listed, for a look at the cause.
 *
 *   node rust/conformance/storm.mjs                          a minute on the Rust daemon
 *   node rust/conformance/storm.mjs --impl node --seed 2     another minute on the TypeScript daemon
 *
 * Then a daemon of either language reads the store that is left. Both must tell the same of it, and give the same
 * answer to what was INTERNAL.
 */
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { parseArgs } from "node:util";
import { fileURLToPath } from "node:url";
import { methodsFor } from "../../packages/daemon/dist/methods.js";
import { UI_EXAMPLE_SPEC } from "../../packages/protocol/dist/agent-ui-example.js";
import * as protocol from "../../packages/protocol/dist/index.js";
import { chance } from "./compare/chance.mjs";
import { openSession } from "./compare/daemon.mjs";
import { everyFeature } from "./compare/features.mjs";
import { pair } from "./compare/phone.mjs";
import { prepare } from "./compare/scenarios/phone-alerts.mjs";
import { hooked, hookedEnv, program, set, writeHooks } from "./compare/hooked.mjs";
import { compareRuns } from "./compare/transcript.mjs";
import { demoStore } from "./compare/workspace.mjs";
import { panicLog, panics } from "./program.mjs";

const ROOT = fileURLToPath(new URL("../../", import.meta.url));
const { z } = createRequire(join(ROOT, "packages/protocol/package.json"))("zod");
const { values: flags } = parseArgs({
  options: {
    impl: { type: "string", default: "rust" },
    bin: { type: "string", default: join(ROOT, "rust/target/debug/orrery-daemon") },
    seed: { type: "string", default: "1" },
    seconds: { type: "string", default: "60" },
    lanes: { type: "string", default: "24" },
    dir: { type: "string" },
  },
});
const seconds = Number(flags.seconds);
/** Longer than any method lets its caller wait. */
const PATIENCE_MS = 90_000;

/** These end or hold up the daemon, reach other machines, or wait for a program that is not here. */
const LEFT_OUT = /^(runtime\.|maintenance|remotes\.|agents\.(detect|ping)$|coordinator\.relay|session\.tool)/;
const WORKFLOWS = ["fails", "waits", "asks", "compare", "listens"];

const pascal = (method) => method.replace(/(^|\.)(\w)/g, (_, _dot, letter) => letter.toUpperCase());
/** Stands for any part of a daemon: the method table only asks whether it is there. */
const any = new Proxy(function () {}, {
  get: (_, key) => (typeof key === "symbol" ? undefined : any),
  apply: () => any,
});
/** What the TypeScript daemon reads the parameters of each method with, as JSON Schemas. */
function schemas() {
  Object.assign(process.env, everyFeature);
  const methods = ["discover", "page", "config", "preflight", "artifact"].map((name) => `operator.${name}`);
  const parts = { maintenance: undefined, operatorReads: { methods } };
  const table = methodsFor(new Proxy(parts, { get: (own, key) => (key in own ? own[key] : any) }));
  const schema = (from) => z.toJSONSchema(from, { io: "input", unrepresentable: "any" });
  return new Map(
    Object.entries(table).map(([method, { params }]) => {
      const read = schema(params);
      // Some read them only once they know who asks.
      const own = protocol[`${pascal(method)}ParamsSchema`];
      return [method, Object.keys(read).length > 1 || !own ? read : schema(own)];
    }),
  );
}

/** What a daemon that has just started is asked, with no parameters. */
const READS = /(^|\.)(list|listNew|get|status|digest|catalog|attention|overview|plan|config)$/;
const shown = (value) => (JSON.stringify(value) ?? "nothing").slice(0, 300);
/** What the ids in some fields begin with. Elsewhere the schema's pattern says so. */
const KINDS = {
  runId: "run_",
  stepRunId: "step_",
  requestId: "hi_",
  workItemId: "wi_",
  artifactId: "art_",
  planId: "plan_",
  messageId: "msg_",
  threadId: "thr_",
  viewId: "view_",
};
/** What the answers so far said, by the name of the field: ids, revisions and texts that may be asked for again. */
class Known {
  #values = new Map();
  constructor(random) {
    this.random = random;
  }
  #keep(key, value) {
    const values = this.#values.get(key) ?? [];
    if (values.includes(value)) return;
    if (values.length < 80) values.push(value);
    else values[this.random.below(values.length)] = value;
    this.#values.set(key, values);
  }
  learn(value, key, depth = 0) {
    if (typeof value === "string" && value.length < 20_000 && key !== "token") {
      this.#keep(key, value);
      // An id says what it is of: `run_…`.
      const kind = /^([a-z]+_)[0-9A-Za-z-]{26,40}$/.exec(value);
      if (kind) this.#keep(kind[1], value);
    } else if (Number.isInteger(value)) this.#keep(key, value);
    else if (Array.isArray(value)) for (const one of value.slice(0, 20)) this.learn(one, key, depth + 1);
    else if (value && typeof value === "object" && depth < 12)
      for (const [name, one] of Object.entries(value)) this.learn(one, name, depth + 1);
  }
  /** Something that a field called `key` was, or an id of that `kind`, and that `fits`. */
  of(key, fits, kind = KINDS[key]) {
    const plain = key.replace(/^(expected|after|before)(?=[A-Z])/, "");
    const names = [key, kind, plain.charAt(0).toLowerCase() + plain.slice(1)];
    const values = [...new Set(names)].flatMap((name) => this.#values.get(name) ?? []).filter(fits);
    return values.length > 0 ? this.random.one(values) : undefined;
  }
}

const JUNK = [
  null,
  true,
  -1,
  1e308,
  "",
  " ",
  "../../etc/passwd",
  "\u0000",
  "é\ud800",
  [],
  {},
  ["__proto__"],
  "x".repeat(5_000),
];

/** Texts for a field that was never heard of. */
const TEXTS = [
  "one",
  "1.0.0",
  "é",
  "a-b",
  "0a0a0a0a-0a0a-4a0a-8a0a-0a0a0a0a0a0a",
  "0a".repeat(32),
  `sha256:${"0a".repeat(32)}`,
  "2026-01-01T00:00:00.000Z",
];
const ULID = "01JZZZZZZZZZZZZZZZZZZZZZZZ";
function textFor(key, { pattern = "", minLength = 0, maxLength = 20_000 }, { one, maybe }, known) {
  const right = new RegExp(pattern, "u");
  const fits = (value) => typeof value === "string" && value.length <= maxLength && right.test(value);
  const prefix = /^\^\(?([a-z]+_)/.exec(pattern)?.[1] ?? "";
  const heard = maybe(0.9) ? known.of(key, fits, prefix || undefined) : undefined;
  if (heard !== undefined) return heard;
  const made = [key, ...TEXTS, "x".repeat(minLength), `${prefix}${ULID}`].filter(fits);
  return made.length > 0 ? one(made) : `${prefix}${ULID}`;
}

/** A value that `schema` lets in, mostly. */
function make(schema, key, { random, known, root }, depth = 0) {
  const { below, one, maybe } = random;
  const inside = (next, name = key) => make(next, name, { random, known, root }, depth + 1);
  if (maybe(0.01) && depth > 0) return one(JUNK);
  if (schema === true || schema === undefined) return known.of(key, () => true) ?? key;
  if (schema.$ref)
    return inside(
      schema.$ref
        .split("/")
        .slice(1)
        .reduce((at, part) => at[part], root),
    );
  if ("const" in schema) return schema.const;
  if (schema.enum) return one(schema.enum);
  const either = schema.anyOf ?? schema.oneOf;
  if (either) return inside(one(either));
  if (schema.allOf) return Object.assign({}, ...schema.allOf.map((next) => inside(next)));
  switch (schema.type) {
    case "string":
      return textFor(key, schema, random, known);
    case "integer":
    case "number": {
      const [least, most] = [schema.minimum ?? 1, Math.min(schema.maximum ?? 100, 1_000)];
      return (maybe(0.7) ? known.of(key, Number.isInteger) : undefined) ?? least + below(Math.max(1, most - least + 1));
    }
    case "boolean":
      return maybe(0.5);
    case "null":
      return null;
    case "array": {
      const length = (schema.minItems ?? 0) + below(3);
      return Array.from({ length }, () => inside(schema.items ?? true));
    }
    default: {
      const made = {};
      for (const [name, next] of Object.entries(schema.properties ?? {}))
        if (schema.required?.includes(name) ? !maybe(0.01) : maybe(0.35)) made[name] = inside(next, name);
      if (typeof schema.additionalProperties === "object" && maybe(0.5))
        made[known.of("id", (value) => typeof value === "string") ?? "one"] = inside(
          schema.additionalProperties,
          "value",
        );
      return made;
    }
  }
}

const work = flags.dir ?? mkdtempSync(join(tmpdir(), "orrery-storm-"));
const store = demoStore(work);
store.restore();
const { workspace, home } = store;
writeHooks(workspace, home, {
  workflows: [hooked("listens", { set }, [{ id: "own", event: "run.started", command: program(home, "note") }])],
  programs: { note: "cat >/dev/null" },
  hooks: [{ id: "note", event: ["run.started", "run.finished"], command: program(home, "note") }],
});
prepare(workspace, home);
const impl = flags.impl === "node" ? "node" : flags.bin;
const open = (by) => openSession({ impl: by, workspace, home, panicLog: panicLog(work), env: hookedEnv });
const session = open(impl);
const troubles = [];

/** What clients said, by method and answer. */
const heard = new Map();
const internal = new Map();
const count = (method, answer) => {
  const code = answer.ok ? "ok" : (answer.error?.code ?? answer.hungUp ?? "no message");
  const codes = heard.get(method) ?? new Map();
  heard.set(method, codes.set(code, (codes.get(code) ?? 0) + 1));
  return code;
};

try {
  const issued = {};
  for (const [name, preset] of Object.entries({ viewer: "viewer", client: "client" }))
    issued[name] = JSON.parse(await session.cli(["auth", "issue", name, "--preset", preset, "--json"])).token;
  const daemon = await session.start({ args: ["--dashboard"] });
  const { methods: offered } = await daemon.must("hello", { protocol: { major: 2, minor: 0 }, client: "storm/1.0.0" });
  const shapes = schemas();
  const asked = offered.filter((method) => !LEFT_OUT.test(method));
  const known = new Known(chance(Number(flags.seed)));
  for (const id of WORKFLOWS) known.learn({ workflowId: id });
  for (let count = 0; count < 3; count++) {
    known.learn(await daemon.must("ui.views.save", { spec: UI_EXAMPLE_SPEC }));
    known.learn(await daemon.must("coordinator.threads.open", {}));
  }
  // Some of what lists tell is there from the start.
  for (const method of asked.filter((name) => /\.(list|get)$/.test(name)))
    known.learn((await daemon.call(method, {}, { quiet: true })).result, "result");
  for (const name of ["one", "two"]) issued[name] = (await pair(daemon, name, { confirming: true, quiet: true })).token;
  const owners = Array.from({ length: 8 }, () => daemon.token);
  const people = [...owners, ...Object.values(issued)];

  const until = Date.now() + seconds * 1_000;
  let alive = true;
  const waits = new Map();
  /** One client: over HTTP, over a socket that it keeps for a while, or gone before its answer. */
  const lane = async (number) => {
    const random = chance(Number(flags.seed) * 1_000 + number);
    const { below, one, maybe } = random;
    let socket;
    let sockets = 0;
    for (let turn = 0; Date.now() < until && alive; turn++) {
      const starts = number < 3;
      const method = starts ? one(["runs.admit", "inputs.list", "runs.list"]) : one(asked);
      const schema = shapes.get(method);
      const params =
        method === "runs.admit"
          ? {
              workflowId: one(WORKFLOWS),
              idempotencyKey: `storm-${number}-${turn}`,
              vars: { by: "asker", play: "one" },
            }
          : make(schema ?? true, method.split(".")[0], { random, known, root: schema });
      const sent = typeof params === "object" ? params : { id: params };
      const as = one(people);
      const waiting = { method, sent, since: Date.now() };
      waits.set(number, waiting);
      let answer;
      if (maybe(0.05)) {
        await cutOff(daemon, as, method, sent, below(4));
        continue;
      }
      if (maybe(0.4)) {
        socket ??= await daemon.socket("a socket", { headers: { authorization: `Bearer ${as}` } });
        const id = ++sockets;
        socket?.send({ kind: "request", id, method, params: sent });
        const over = (message) => message.closed !== undefined || (message.kind === "response" && message.id === id);
        answer = (await socket?.wait(over, PATIENCE_MS)) ?? { hungUp: socket ? "said nothing" : "no socket" };
        if (answer.closed !== undefined) answer = { hungUp: `closed ${answer.closed}` };
        if (answer.hungUp || maybe(0.05)) {
          socket?.close();
          socket = undefined;
        }
        if (socket && socket.messages.length > 200) socket.messages.splice(0);
      } else answer = await daemon.call(method, sent, { quiet: true, as, patienceMs: PATIENCE_MS });
      const code = count(method, answer);
      if (code === "INTERNAL" || answer.hungUp === "said nothing" || /no answer/.test(answer.hungUp ?? "")) {
        const what = `${method}: ${(answer.error?.message ?? answer.hungUp).replaceAll(/\s+/g, " ").slice(0, 300)}`;
        if (!internal.has(what)) internal.set(what, { method, sent });
      }
      if (answer.hungUp === "ECONNREFUSED") alive = false;
      // Whose credential was taken away is asked a few times more.
      if (code === "AUTH_INVALID" && maybe(0.2) && as !== daemon.token && people.includes(as))
        people.splice(people.indexOf(as), 1);
      if (answer.ok && method !== "devices.pairBegin") known.learn(answer.result, method.split(".")[0]);
    }
    waits.delete(number);
    socket?.close();
  };
  const began = performance.now();
  /** Whoever still waits long after the last request was sent is named, whether an answer comes or not. */
  const late = setTimeout(
    () => {
      for (const { method, sent, since } of waits.values())
        console.log(`  LATE ${Date.now() - since} ms: ${method} ${JSON.stringify(sent).slice(0, 400)}`);
    },
    (seconds + 10) * 1_000,
  );
  const lanes = Promise.all(Array.from({ length: Number(flags.lanes) }, (_, number) => lane(number)));
  // Whoever resumed a run waits as long as the run does, so the ones that still ask are given up.
  let over = false;
  const done = lanes.finally(() => (over = true));
  await pause(seconds * 1_000);
  while (!over && alive) {
    const { result } = await daemon.call("inputs.list", {}, { quiet: true });
    for (const runId of new Set((result?.inputs ?? []).map((input) => input.runId)))
      await daemon.call("runs.cancel", { runId, reason: "The storm is over." }, { quiet: true });
    await pause(500);
  }
  await done;
  clearTimeout(late);
  const took = performance.now() - began - seconds * 1_000;

  const total = [...heard.values()].flatMap((codes) => [...codes.values()]).reduce((sum, each) => sum + each, 0);
  const good = [...heard.values()].reduce((sum, codes) => sum + (codes.get("ok") ?? 0), 0);
  console.log(
    `${total} requests of ${heard.size} methods, ${good} of them granted; the last answer ${Math.round(took)} ms late`,
  );
  if (flags.dir)
    keep("answers", Object.fromEntries([...heard].map(([method, codes]) => [method, Object.fromEntries(codes)])));
  for (const [what, { sent }] of internal) console.log(`  INTERNAL ${what}\n    ${JSON.stringify(sent).slice(0, 400)}`);
  if (!alive) troubles.push("the daemon went away");
  else {
    const answer = await daemon.call("runs.list", {}, { quiet: true });
    if (!answer.ok) troubles.push(`it answers ${JSON.stringify(answer)}`);
  }
  const stopping = performance.now();
  await daemon.stop();
  const { value: end } = session.transcript.at(-1);
  console.log(`stopped in ${Math.round(performance.now() - stopping)} ms with ${end.code ?? end.signal}`);
  if (end.code !== 0) troubles.push(`it ended with ${end.code ?? end.signal}: ${end.stderr.slice(-5).join("\n")}`);
  // Only a debug build notes its panics where `panics` finds them. Any daemon logs them.
  const logged = end.stderr.map((line) => (typeof line === "string" ? line : JSON.stringify(line)));
  for (const line of logged.filter((line) => /uncaught exception/i.test(line))) troubles.push(`it logged ${line}`);
  for (const { message, place } of panics(work)) troubles.push(`it panicked at ${place}: ${message}`);

  // One after the other, on the store as the storm left it, once a first one has taken up the runs that go on.
  await told(impl, []);
  const again = [...internal.values()];
  const [left, right] = [await told("node", again), await told(flags.bin, again)];
  if (flags.dir) for (const [name, run] of Object.entries({ left, right })) keep(name, run);
  for (const { path, left: a, right: b } of compareRuns(left, right, new Map()).differences)
    troubles.push(`they tell something else at ${path}\n  TypeScript  ${shown(a)}\n  Rust        ${shown(b)}`);
} finally {
  session.close();
  if (!flags.dir) rmSync(work, { recursive: true, force: true });
}
for (const trouble of troubles) console.log(`TROUBLE ${trouble}`);
process.exitCode = troubles.length > 0 ? 1 : 0;

function keep(name, value) {
  writeFileSync(join(work, `${name}.json`), JSON.stringify(value, undefined, 2));
}

/**
 * What a daemon of `by` tells of the store. It is asked again what the storm was answered INTERNAL to: a daemon
 * of the other language must say the same.
 */
async function told(by, requests) {
  const since = Date.now() - 1_000;
  const reader = open(by);
  try {
    const daemon = await reader.start({ args: ["--dashboard"] });
    const { methods } = await daemon.must("hello", { protocol: { major: 2, minor: 0 }, client: "storm/1.0.0" });
    for (const method of methods.filter((name) => READS.test(name))) await daemon.call(method, {});
    for (const { runId } of (await daemon.must("runs.list", {}, { quiet: true })).runs) {
      await daemon.call("runs.get", { runId });
      await daemon.call("runs.events", { runId });
    }
    for (const { method, sent } of requests) await daemon.call(method, sent);
    await daemon.stop();
    return { since, until: Date.now() + 1_000, transcript: reader.transcript, files: [] };
  } finally {
    reader.close();
  }
}

/** A request whose client goes away in the middle of it, or before its answer. */
function cutOff({ url }, token, method, params, afterMs) {
  return new Promise((resolve) => {
    const body = JSON.stringify({ kind: "request", id: 1, method, params });
    const head = [
      "POST /rpc HTTP/1.1",
      `host: ${url.host}`,
      `authorization: Bearer ${token}`,
      "content-type: application/json",
      `content-length: ${Buffer.byteLength(body)}`,
    ].join("\r\n");
    const wire = connect(Number(url.port), url.hostname, () =>
      wire.write(`${head}\r\n\r\n${afterMs % 2 ? body : body.slice(0, 20)}`, () =>
        setTimeout(() => wire.destroy(), afterMs),
      ),
    );
    wire.once("error", () => {});
    wire.once("close", resolve);
  });
}
