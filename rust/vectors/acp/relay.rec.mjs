// The relay between an agent and the MCP servers that Orrery starts for it, moment by moment. The servers are played
// here line by line, and so are the policy that decides a request, the person who fills in a form, Orrery's own tools
// and the clock. A case is a list of steps; the relay is left alone until it has nothing more to do between one step
// and the next. What each of them heard is kept in its order.
import * as acp from "../../../packages/agents/node_modules/@agentclientprotocol/sdk/dist/v1/stable/acp.js";
import { createMcpRelay } from "../../../packages/agents/src/mcp-relay.js";
import { quietly } from "./quiet.mjs";

const settle = async () => {
  for (let i = 0; i < 25; i++) await new Promise((resolve) => setImmediate(resolve));
};

/** Whose an event is, of what a session heard. */
function party([what, whose]) {
  if (["sent", "killed"].includes(what)) return `server ${whose}`;
  if (["answered", "failed"].includes(what)) return `the agent's ${whose}`;
  if (["spawn", "authorize", "for", "recheck", "dispatch", "retired"].includes(what)) return "the policy";
  if (["form", "form over"].includes(what)) return "the person";
  return what;
}

/**
 * What was heard, in each step party by party. Which of two hears first what follows from one step is chance here, and
 * for nobody to see.
 */
function byParty(heard) {
  const steps = [];
  for (const event of heard) {
    const isStep = event.length === 1 && !["closed", "may write"].includes(event[0]);
    if (isStep || steps.length === 0) steps.push([event]);
    else steps.at(-1).push(event);
  }
  return steps.flatMap(([step, ...events]) => {
    const parties = Map.groupBy(events, party);
    return [step, ...[...parties.keys()].sort().flatMap((of) => parties.get(of))];
  });
}

/** A clock that moves only when it is told to, for all that waits by it meanwhile. */
function stopTheClock() {
  const real = {
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
    timeout: AbortSignal.timeout,
  };
  const due = new Map();
  let now = 0;
  let last = 0;
  globalThis.setTimeout = (work, ms = 0, ...args) => {
    due.set(++last, { at: now + ms, work: () => work(...args) });
    return last;
  };
  globalThis.clearTimeout = (timer) => void due.delete(timer);
  AbortSignal.timeout = (ms) => {
    const controller = new AbortController();
    const why = new DOMException("The operation was aborted due to timeout", "TimeoutError");
    globalThis.setTimeout(() => controller.abort(why), ms);
    return controller.signal;
  };
  return {
    async pass(ms) {
      for (const end = now + ms; now < end;) {
        now += 10;
        for (const [timer, { at, work }] of due) if (at <= now && due.delete(timer)) work();
        await settle();
      }
    },
    goOn() {
      globalThis.setTimeout = real.setTimeout;
      globalThis.clearTimeout = real.clearTimeout;
      AbortSignal.timeout = real.timeout;
    },
  };
}

const INITIALIZED = {
  protocolVersion: "2025-06-18",
  capabilities: { tools: { listChanged: true } },
  serverInfo: { name: "real", version: "3" },
  instructions: "Ask s3cret things.",
};
const OWN = {
  name: "own",
  serverInfo: { name: "own", version: "1" },
  instructions: "Orrery's own.",
  tools: [
    { name: "note", description: "Writes.", inputSchema: { type: "object" } },
    { name: "read", description: "Reads.", inputSchema: { type: "object" } },
  ],
  timeoutMs: 300,
};
const without = (value) => (value === undefined ? null : value);

async function play({ servers, elicit, admitted, opens, obeys, fails, steps }) {
  const clock = stopTheClock();
  const heard = [];
  const logs = [];
  const processes = [];
  let spawned = 0;
  const log = (level) => (message, fields) => void logs.push([level, message, fields ?? {}]);
  const logger = { debug: log("debug"), info: log("info"), warn: log("warn"), error: log("error") };
  logger.child = () => logger;

  const host = {
    async spawnAgent({ id, command, args, env }, { cwd, env: around, withheldEnv }) {
      heard.push(["spawn", id, command, args, env, cwd, without(around), without(withheldEnv)]);
      if (fails.includes(spawned++)) throw new Error("no such program");
      const process = { server: id.slice("mcp-".length), requests: [], gone: false };
      const number = processes.push(process) - 1;
      const encoder = new TextEncoder();
      const decoder = new TextDecoder();
      let output;
      let text = "";
      process.write = (line) => {
        if (!process.gone && !process.silent) output.enqueue(encoder.encode(line));
      };
      process.end = () => {
        if (!process.gone && !process.silent) output.close();
        process.silent = true;
      };
      const exited = new Promise((resolve) => {
        process.exit = (how) => {
          if (process.gone) return;
          process.end();
          process.gone = true;
          resolve(how);
        };
      });
      const input = new WritableStream({
        async write(chunk) {
          await process.busy?.promise;
          if (process.gone) return;
          const lines = (text += decoder.decode(chunk, { stream: true })).split("\n");
          text = lines.pop();
          for (const line of lines) {
            const message = JSON.parse(line);
            heard.push(["sent", number, line]);
            if (message.method && message.id !== undefined) process.requests.push(message.id);
            if (opens && message.method === "initialize")
              process.write(`${JSON.stringify({ jsonrpc: "2.0", id: message.id, result: INITIALIZED })}\n`);
          }
        },
      });
      return {
        stream: acp.ndJsonStream(input, new ReadableStream({ start: (controller) => void (output = controller) })),
        pid: 1_000_000 + number,
        exited,
        stderrTail: () => "",
        kill(signal) {
          if (process.gone) return;
          heard.push(["killed", number, signal]);
          if (obeys === "refuses") throw new Error("signal refused");
          if (obeys === "every" || (obeys === "kill" && signal === "SIGKILL")) process.exit({ code: null, signal });
        },
      };
    },
  };

  const policy = {};
  const held = [];
  /** What the policy says at `point` now: it refuses, is not done yet, or allows. */
  const decide = (point, signal) => {
    const now = policy[point];
    if (now !== "hold") return now ? Promise.reject(new Error(now)) : Promise.resolve();
    const retired = () => heard.push(["retired", point]);
    signal?.addEventListener("abort", retired, { once: true });
    return new Promise((resolve, reject) => {
      held.push((why) => {
        signal?.removeEventListener("abort", retired);
        if (why) reject(new Error(why));
        else resolve();
      });
    });
  };
  let turn = new AbortController();
  let turns = 1;
  const forms = [];
  const local = [];
  let admit;
  const mayBeServed = new Promise((resolve) => (admit = resolve));
  if (admitted !== "later") admit(admitted);
  const relay = createMcpRelay({
    host,
    cwd: "/work",
    env: { PATH: "/bin" },
    withheldEnv: ["KEY"],
    redact: (text) => text.replaceAll("s3cret", "[REDACTED]"),
    servers: servers.map((name) => ({ name, command: `/bin/${name}`, args: ["--it"], env: { TOKEN: "s3cret" } })),
    local: [
      {
        ...OWN,
        call(tool, args, signal, { turnId, toolCallId, committing }) {
          heard.push(["own", tool, without(args), without(turnId), without(toolCallId)]);
          return new Promise((resolve, reject) => {
            const over = () => heard.push(["own over", at]);
            signal.addEventListener("abort", over, { once: true });
            const at =
              local.push({ resolve, reject, committing, done: () => signal.removeEventListener("abort", over) }) - 1;
          });
        },
      },
    ],
    admitted: mayBeServed,
    logger,
    clientInfo: { name: "orrery", version: "0.1.0" },
    async authorize(call, request, context) {
      heard.push(["authorize", call.server, call.method, without(call.tool), without(call.arguments)]);
      heard.push(["for", call.local === true, without(context?.toolUseId)]);
      await decide("authorize", request);
      const [signal, turnId] = [turn.signal, `turn-${turns}`];
      return {
        signal,
        turnId,
        recheck() {
          heard.push(["recheck", call.method]);
          return decide("recheck");
        },
        dispatch() {
          heard.push(["dispatch", call.method]);
          if (policy.dispatch) throw new Error(policy.dispatch);
        },
      };
    },
    ...(elicit && {
      elicit(request, signal, context) {
        heard.push([
          "form",
          request.server,
          request.message,
          without(request.requestedSchema),
          without(context?.toolUseId),
        ]);
        return new Promise((resolve, reject) => {
          const over = () => heard.push(["form over", at]);
          signal.addEventListener("abort", over, { once: true });
          const at = forms.push({ resolve, reject, done: () => signal.removeEventListener("abort", over) }) - 1;
        });
      },
    }),
    startTimeoutMs: 400,
    requestTimeoutMs: 1_000,
    exitGraceMs: 50,
  });

  const nobody = acp.ndJsonStream(new WritableStream(), new ReadableStream());
  const connection = acp.client({ name: "test" }).connect(nobody);
  const declared = relay.declare(connection.agent);
  const asked = [];
  const answers = [];
  const nameless = (value) => JSON.parse(JSON.stringify(value).replace(/:[0-9a-f]{8}-[0-9a-f-]{27}/g, ""));

  const does = {
    ask({ server, method, params, over, id, use }) {
      const controller = new AbortController();
      const at = asked.push(controller) - 1;
      const { signal } = controller;
      const answer = over
        ? relay.handleRequest({
            params: {
              serverId: declared.find(({ name }) => name === server)?.serverId ?? server,
              requestId: id,
              method,
              params,
            },
            signal,
            agent: connection.agent,
          })
        : relay.serve(server, { method, params, signal }, use ? { toolUseId: use } : undefined);
      answers.push(null);
      answer.then(
        (value) => {
          heard.push(["answered", at]);
          answers[at] = nameless(value);
        },
        ({ code, message, data }) => {
          heard.push(["failed", at]);
          answers[at] = nameless({ failed: { code: without(code), message, data: without(data) } });
        },
      );
    },
    cancel: (at) => asked[at % asked.length]?.abort(),
    turn() {
      turn.abort();
      turn = new AbortController();
      turns++;
    },
    policy: ([point, says]) => void (policy[point] = says),
    release: (why) => held.shift()?.(why),
    pass: (ms) => clock.pass(ms),
    admit: (whether) => admit(whether),
    /** A line of the server's latest process, with the id of one of the requests that it was sent. */
    line({ server, to, text }) {
      const process = processes.findLast((process) => process.server === server);
      if (!process) return;
      const { requests } = process;
      if (text.includes("$id") && requests.length === 0) return;
      process.write(`${text.replaceAll("$id", JSON.stringify(requests.at(-1 - (to % requests.length))))}\n`);
    },
    /** From now on the server reads nothing, until it does again. */
    busy(server) {
      const process = processes.findLast((process) => process.server === server);
      if (process) process.busy ??= Promise.withResolvers();
    },
    reads(server) {
      const process = processes.findLast((process) => process.server === server);
      process?.busy?.resolve();
      if (process) delete process.busy;
    },
    end: (server) => processes.findLast((process) => process.server === server)?.end(),
    exit: (server) => processes.findLast((process) => process.server === server)?.exit({ code: 1, signal: null }),
    person({ form, answer, why }) {
      const asks = forms[form % forms.length];
      asks?.done();
      if (why) asks?.reject(new Error(why));
      else asks?.resolve(answer);
    },
    own({ call, does, text }) {
      const one = local[call % local.length];
      if (!one || one.over) return;
      if (does === "commits") {
        try {
          one.committing();
          heard.push(["may write"]);
        } catch (error) {
          heard.push(["may not write", error.message]);
        }
        return;
      }
      one.done();
      one.over = true;
      if (does === "fails") one.reject(new Error(text));
      else one.resolve({ content: [{ type: "text", text }], ...(does === "says no" && { isError: true }) });
    },
    close: () => void relay.close().then(() => heard.push(["closed"])),
  };

  // A server that broke the protocol and cannot be ended: nobody waits for its end. The daemon logs that failure as
  // one that nobody caught; see DIFFERENCES.md.
  const unheard = () => {};
  process.on("unhandledRejection", unheard);
  try {
    await settle();
    for (const step of steps) {
      heard.push([Object.keys(step).join()]);
      for (const [what, how] of Object.entries(step)) await does[what](how);
      await settle();
    }
    return { heard: byParty(heard), answers, logs };
  } finally {
    process.off("unhandledRejection", unheard);
    clock.goOn();
  }
}

const META = {
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientInfo": { name: "agent", version: "0" },
  "io.modelcontextprotocol/clientCapabilities": {},
};
const LONG = `s3cret\u001b [31m  and\n\n${"very ".repeat(120)}long👋`;
const say = (message) => JSON.stringify({ jsonrpc: "2.0", ...message }).replaceAll('"$id"', "$id");

/** One session of a relay, by its number: always the same. */
function madeUp(seed) {
  let state = seed + 1;
  const random = () => {
    state = (Math.imul(state, 1_664_525) + 1_013_904_223) >>> 0;
    return ((state ^ (state >>> 15)) >>> 0) / 2 ** 32;
  };
  const number = (below) => Math.floor(random() * below);
  const pick = (...from) => from[number(from.length)];
  const chance = (share) => random() < share;

  const servers = pick(["one"], ["one"], ["one", "two"], ["one", "own"], []);
  const target = () => pick(...servers, "one", "own", "one", ...(chance(0.1) ? ["none"] : []));
  const params = () => {
    const base = pick({}, { name: "note" }, { name: "say", arguments: { b: 1, a: [1.5, "é"] } }, { cursor: "x" });
    const own = pick({}, {}, { "own/meta": 1 }, { progressToken: 7 });
    return pick(
      { ...base, _meta: { ...META, ...own } },
      { ...base, _meta: { ...META, ...own } },
      { ...base, _meta: { ...META, ...own } },
      { ...base, _meta: { ...META, ...own } },
      { ...base, _meta: { ...META, ...own } },
      { ...base, _meta: { ...META, "io.modelcontextprotocol/protocolVersion": pick("2025-06-18", 5) } },
      { ...base, _meta: pick(own, null, [], "text") },
      base,
    );
  };
  const call = (server) => ({
    name: chance(0.9) ? (server === "own" ? pick("note", "read") : "say") : pick("say", "", 5, "a s3cret tool"),
    ...pick({}, { arguments: { x: 1 } }, { arguments: { x: 1 } }, { arguments: [1] }, { arguments: null }),
    _meta: { ...META, ...pick({}, {}, { "own/meta": 1 }) },
  });
  let requests = 0;
  const ask = () => {
    const server = target();
    const acts = chance(0.7);
    const listing = pick("server/discover", "tools/list", "ping");
    const method = acts
      ? "tools/call"
      : chance(0.8)
        ? listing
        : pick("resources/list", "initialize", "notifications/x", "");
    const over = server === "own" ? chance(0.95) : chance(0.6);
    return {
      server,
      method,
      params: acts && chance(0.95) ? call(server) : params(),
      over,
      id: over ? `r${chance(0.9) ? ++requests : 1}` : null,
      use: over || chance(0.5) ? null : `toolu_${number(9)}`,
    };
  };
  const answer = () =>
    pick(
      { result: { content: [{ type: "text", text: "done" }], isError: false } },
      { result: { content: [], structuredContent: { b: 1, a: null } } },
      { result: { tools: [{ name: "say", inputSchema: {} }], nextCursor: "2" } },
      { error: { code: -32050, message: LONG, data: "s3cret" } },
      { error: { code: 7, message: "no" } },
    );
  const odd = () =>
    pick(
      say({ id: "$id", result: {}, error: { code: 1, message: "and" } }),
      say({ id: "$id" }),
      say({ id: "$id", result: null }),
      say({ id: "$id", result: [1] }),
      say({ id: "$id", result: "text" }),
      say({ id: "$id", error: null }),
      say({ id: "$id", error: "no" }),
      say({ id: "$id", error: { code: 1.5, message: "x" } }),
      say({ id: "$id", error: { code: "1", message: "x" } }),
      say({ id: "$id", error: { code: 1 } }),
      '{"jsonrpc":"2.0","id":$id.0,"result":{"as":"a fraction"}}',
      '{"jsonrpc":"2.0","id":$ide0,"error":{"code":-3.2e1,"message":"in tens"}}',
      '{"jsonrpc":"2.0","id":$id,"error":{"code":3e3,"message":"in thousands"}}',
      '{"jsonrpc":"2.0","id":$id,"error":{"code":-0,"message":""}}',
      '{"id":$id,"result":{"without":"a version"}}',
      '{"jsonrpc":"1.0","id":$id,"result":{"another":"version"}}',
      say({ id: 99, result: {} }),
      '{"jsonrpc":"2.0","id":"$id","result":{}}',
      say({ id: null, result: {} }),
      say({ result: {} }),
      say({ method: 5, id: 1 }),
      say({ method: null }),
      say({ method: "ping", id: null }),
      say({ method: "ping", id: { a: 1 } }),
      say({ method: "ping", id: true }),
      "[]",
      `[${say({ id: "$id", result: {} })}]`,
      "null",
      "5",
      '"text"',
      "{",
      "not JSON",
      "",
      "   ",
      "{}",
    );
  const wants = () =>
    pick(
      say({ method: "notifications/progress", params: { progressToken: 7, progress: 1 } }),
      say({ method: "notifications/tools/list_changed" }),
      say({ id: 1, method: "ping" }),
      say({ id: 1.5, method: "sampling/createMessage", params: {} }),
      say({ id: "roots", method: "roots/list" }),
      say({ id: "", method: "" }),
    );
  const form = () =>
    say({
      id: pick(1, 2, "form", 0),
      method: "elicitation/create",
      ...pick(
        { params: { message: "Which s3cret?", requestedSchema: { type: "object", properties: { b: {}, a: {} } } } },
        { params: { mode: "form", message: "Which?", requestedSchema: { type: "object" } } },
        { params: { mode: "form", message: "Which?", requestedSchema: { type: "object" } } },
        { params: pick({ mode: "url", url: "https://example.com" }, { mode: null, message: "x" }, { message: 5 }, {}) },
        pick({}, { params: [1] }, { params: null }, { params: "text" }),
      ),
    });
  const line = (text) => ({ line: { server: target(), to: chance(0.75) ? 0 : number(4), text } });
  const says = () => pick("not s3cret now", "hold", "hold", null, null, "too\tlate");
  const once = [
    [30, () => ({ ask: ask() })],
    [18, () => line(say({ id: "$id", ...answer() }))],
    [7, () => line(odd())],
    [4, () => line(wants())],
    [9, () => line(form())],
    [
      6,
      () => ({
        person: {
          form: number(3),
          ...pick(
            { answer: { action: "accept", content: { b: 1, a: "s3cret" } } },
            { answer: { action: "accept", content: {} } },
            { answer: { action: "decline" } },
            { answer: { action: "cancel" } },
            { why: "nobody is there" },
          ),
        },
      }),
    ],
    [6, () => ({ cancel: number(6) })],
    [3, () => ({ turn: null })],
    [7, () => ({ policy: [pick("authorize", "recheck", "dispatch"), says()] })],
    [6, () => ({ release: chance(0.7) ? null : "after s3cret thought" })],
    [5, () => ({ pass: pick(60, 110, 310, 410, 1_010) })],
    [2, () => ({ exit: target() })],
    [2, () => ({ end: target() })],
    [3, () => ({ busy: target() })],
    [4, () => ({ reads: target() })],
    [
      8,
      () => ({
        own: { call: number(3), does: pick("commits", "answers", "answers", "says no", "fails"), text: "own" },
      }),
    ],
    [1, () => ({ close: null })],
  ];
  const all = once.reduce((sum, [weight]) => sum + weight, 0);
  const step = () => {
    let at = random() * all;
    return once.find(([weight]) => (at -= weight) < 0)[1]();
  };
  const input = {
    servers,
    elicit: chance(0.8),
    admitted: chance(0.85) ? true : pick("later", "later", false),
    opens: chance(0.8),
    obeys: pick("every", "every", "every", "kill", "none", "refuses"),
    fails: chance(0.1) ? [number(2)] : [],
    steps: [{ ask: ask() }],
  };
  if (input.admitted === "later" && chance(0.5)) once.push([20, () => ({ admit: chance(0.8) })]);
  for (let left = 4 + number(16); left > 0; left--) input.steps.push(step());
  if (input.admitted === "later") input.steps.splice(number(input.steps.length + 1), 0, { admit: true });
  if (chance(0.7)) input.steps.push({ close: null });
  // `dispatch` is asked in the same moment as the write: it cannot wait.
  for (const { policy } of input.steps) if (policy?.[0] === "dispatch" && policy[1] === "hold") policy[1] = null;
  input.steps.push({ pass: 110 });
  return input;
}

export default {
  session: {
    run: (input) => quietly(() => play(input)),
    cases: Array.from({ length: 60 }, (_, seed) => ({ input: madeUp(seed) })),
  },
  /** As many more, from one number on. */
  many: {
    run: async ([from, count]) => {
      const told = [];
      for (let seed = from; seed < from + count; seed++) {
        const input = madeUp(seed);
        told.push({ seed, input, answer: await quietly(() => play(input)) });
      }
      return told;
    },
  },
};
