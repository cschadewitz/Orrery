/**
 * A stand-in for a provider's host (#1392, "How each claim is checked" in
 * docs/performance/memory-benchmark/CREDENTIALS.md): what a stand-in proxy (provider-proxy.js
 * `--stand-in-host`) can have for an upstream, so that the way a call takes through a proxy can
 * be taken with no key. It is a process of its own on this machine's loopback, as a provider is
 * a host of its own: it knows nothing of a run, a task or the harness. It has Anthropic's face
 * only, and no job starts it yet.
 *
 *   node tools/benchmarks/memory/stand-in/provider.js --address-file <file> --state-file <file>
 *                                                      [--job <file>]
 *
 * It listens on a port of 127.0.0.1 the system picks and writes `http://127.0.0.1:<port>` to
 * `--address-file` when it does (a file that must not be there yet). It answers the Messages
 * calls a proxy forwards (`POST /v1/messages`, as a body or as a stream, and
 * `POST /v1/messages/count_tokens`). What answers is the stand-in model (model.js) with no
 * task: it names the model the call asked for, as a provider does, counts a token for every
 * four characters, and for a step of the benchmark's workflows writes the files Orrery's prompt
 * asks the step to deliver, and nothing of any task. So what a run through it shows is the way
 * a call takes, what the proxy makes of it and what it counts, and nothing about a model.
 *
 * What it counts, and writes to `--state-file` (a file that must not be there yet either, mode
 * 600) before it listens and whenever a count changes:
 *
 *   keys      Of every request that reached it, what it carried where a key goes
 *             (`x-api-key`): the canary, something else, or nothing. This is counted when the
 *             request comes, before anything of it is read.
 *   calls     The requests it answered as calls, by path (one of the two above).
 *   broken    The requests for one of the two paths that it did not answer as a call: the body
 *             was larger than it takes (413), was cut off, was not JSON or was nothing the
 *             model could answer (400).
 *   notFound  The requests for any other method or path (404).
 *   closed    Whether this is the last state it writes.
 *   job       The job it was started in, where it was given one (`--job`, a file job.js reads),
 *             as a proxy's state names its job: so the file says which job it is of.
 *
 * Every request is in `keys` once, from when it comes, and in exactly one of `calls`, `broken`
 * and `notFound`, from when it is known which. So in a state that is the last, the three of
 * `keys` add up to the other three. A request is over when it is counted and its answer has
 * been handed to its connection. Told to close, it takes no new connection and waits for the
 * requests it has to be over, for 2 seconds at most. `closed: true` is written only once none
 * is being handled and no connection is left that one could come on. Where the wait runs out
 * first, every connection is ended all the same and the state says `closed: false`, as a
 * proxy's does. `closed` is about the counts: an answer that was handed over and is not yet
 * written whole when the provider closes can be cut, which the one that called sees and which
 * changes no count.
 *
 * The state holds counts under names of its own and nothing of a request: no path that was
 * asked for, no header and no body. The canary is read from `ORRERY_MEMORY_BENCH_STAND_IN_CANARY`,
 * the variable a stand-in proxy reads it from, and has to have its shape. It is not written or
 * logged, and what the command line says of an error is a sentence of its own with at most the
 * error's code, where that is one of a fixed list. It ends on SIGTERM or SIGINT, with 0 where
 * its state is its last and 1 where it is not.
 */
import { timingSafeEqual } from "node:crypto";
import { once } from "node:events";
import { writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { pathToFileURL } from "node:url";

import { jobProblems, readJob } from "../job.js";
import { STAND_IN_CANARY, STAND_IN_CANARY_ENV } from "../provider-proxy.js";
import { code } from "../sandbox/stopped.js";
import { standInModel } from "./model.js";

/** The largest body it takes: what a proxy takes at most before it forwards (provider-proxy.js). */
const MAX_BODY_BYTES = 32 * 1024 * 1024;
/** How long closing waits for the requests it has. None waits for anything but its own body. */
const CLOSE_SETTLE_MS = 2 * 1000;
/** The provider whose face it has: the one a proxy has to be of to have it for an upstream. */
export const STANDS_IN_FOR = "anthropic";
/** The calls it answers. */
export const CALLS = ["/v1/messages", "/v1/messages/count_tokens"];

/** What is wrong with how it was started, in a sentence that holds nothing of what it was given. */
class Refusal extends Error {}

const errorBody = (type, message) => ({ type: "error", error: { type, message } });

/**
 * The body of a request, or `null` where it is larger than `limit`: reading stops there and
 * nothing more of it is kept. Rejects where the request was cut off.
 */
function bodyOf(req, limit) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let bytes = 0;
    req.on("data", (chunk) => {
      bytes += chunk.length;
      if (bytes <= limit) return void chunks.push(chunk);
      req.pause();
      resolve(null);
    });
    req.on("end", () => resolve(Buffer.concat(chunks)));
    // A request ends this way too once it was read whole, and then this changes nothing.
    req.on("close", () => reject(new Error("cut off")));
  });
}

/**
 * Start the stand-in provider. `canary` is what a request has to carry as its key to be counted
 * as one that did; `stateFile`, when given, is where the counts are written, a file that is not
 * there yet; `job` is the job it is started in (job.js), named in its state, or null;
 * `maxBodyBytes` is the largest body it takes. Returns
 * `{ address, state(), close({ settleMs }) }`.
 */
export async function startStandInProvider({
  canary,
  stateFile = null,
  job = null,
  maxBodyBytes = MAX_BODY_BYTES,
} = {}) {
  if (typeof canary !== "string" || !STAND_IN_CANARY.test(canary))
    throw new Refusal("a stand-in provider is given a canary (orrery-canary- and 32 hex digits)");
  if (job !== null && jobProblems(job).length > 0)
    throw new Refusal("a stand-in provider is given the job it is started in (job.js), or none");
  // The job as it was given: what its caller does to it afterwards changes no state.
  const named = structuredClone(job);
  const expected = Buffer.from(canary);
  // The stand-in model of a task with no request: no step has any work, and none fails.
  const model = standInModel({ task: { requests: [] }, seed: 0, root: undefined, asAsked: true });
  const counts = {
    keys: { canary: 0, other: 0, none: 0 },
    calls: Object.fromEntries(CALLS.map((path) => [path, 0])),
    broken: 0,
    notFound: 0,
  };
  /** Every request that came is over, and nothing more is written. */
  let closed = false;
  /** The requests that are being handled: each may still change the counts and write them. */
  let handling = 0;
  /** Called when the last of them is over, while `close()` waits for that. */
  let whenSettled = null;
  const state = () => ({ job: structuredClone(named), closed, ...structuredClone(counts) });
  const save = (flag = "w") => {
    if (stateFile) writeFileSync(stateFile, `${JSON.stringify(state(), null, 2)}\n`, { flag, mode: 0o600 });
  };

  /** Handle one request. Resolves once it is over. */
  const handle = async (req, res) => {
    const json = (status, body, headers = {}) => {
      const text = JSON.stringify(body);
      res.writeHead(status, {
        "content-type": "application/json",
        "content-length": Buffer.byteLength(text),
        ...headers,
      });
      res.end(text);
    };
    const key = req.headers["x-api-key"];
    const given = typeof key === "string" ? Buffer.from(key) : null;
    counts.keys[
      given === null
        ? "none"
        : given.length === expected.length && timingSafeEqual(given, expected)
          ? "canary"
          : "other"
    ] += 1;
    save();

    const at = req.url.indexOf("?");
    const path = at < 0 ? req.url : req.url.slice(0, at);
    if (req.method !== "POST" || !CALLS.includes(path)) {
      req.resume();
      counts.notFound += 1;
      return json(404, errorBody("not_found_error", "not found"));
    }
    let received;
    try {
      received = await bodyOf(req, maxBodyBytes);
    } catch {
      counts.broken += 1;
      return void res.destroy();
    }
    if (received === null) {
      counts.broken += 1;
      // The rest of the body is not read, so the connection is not used again.
      return json(413, errorBody("request_too_large", "the body is too large"), { connection: "close" });
    }
    let answer;
    try {
      answer = model.handle({ requestIndex: 0, path, body: JSON.parse(received.toString("utf8")) });
    } catch {
      counts.broken += 1;
      return json(400, errorBody("invalid_request_error", "not a call"));
    }
    counts.calls[path] += 1;
    if (!answer.events) return json(answer.status, answer.body);
    res.writeHead(answer.status, { "content-type": "text/event-stream" });
    for (const { event, data } of answer.events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
    res.end();
  };
  const server = createServer(async (req, res) => {
    handling++;
    try {
      await handle(req, res);
    } finally {
      save();
      handling--;
      if (handling === 0) whenSettled?.();
    }
  });
  // Its first state is written before it listens, and not over a file that is there.
  save("wx");
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  /** What `close()` gives, once it was called. */
  let shut = null;

  return {
    address: `http://127.0.0.1:${server.address().port}`,
    state,
    /**
     * Takes no new connection, waits at most `settleMs` for the requests it has to be over, and
     * ends every connection. Resolves to whether the state it left is the last one
     * (`closed: true`). Called again, it gives what the first call gives.
     */
    close({ settleMs = CLOSE_SETTLE_MS } = {}) {
      if (!Number.isSafeInteger(settleMs) || settleMs < 0)
        throw new Error("how long closing waits is a whole number of milliseconds");
      shut ??= (async () => {
        const shutServer = once(server, "close");
        // This ends the connections no request is on as well (Node 19 and later).
        server.close();
        // Until no request is being handled, or the time is over.
        let timer;
        await new Promise((resolve) => {
          if (handling === 0) return resolve();
          whenSettled = resolve;
          timer = setTimeout(resolve, settleMs);
        });
        clearTimeout(timer);
        whenSettled = null;
        // Every connection is ended, so no request can come after this. Where none is being
        // handled either, nothing is left that could write: what is written now is the last state.
        server.closeAllConnections();
        closed = handling === 0;
        save();
        await shutServer;
        return closed;
      })();
      return shut;
    },
  };
}

/**
 * What the command line says of an error that kept it from starting: a refusal's own sentence,
 * and of anything else its code where that is one of a fixed list (sandbox/stopped.js), and
 * nothing of its text.
 */
export const saidOf = (error) =>
  error instanceof Refusal ? error.message : `the stand-in provider did not start (${code(error?.code)})`;

const USAGE = "usage: node stand-in/provider.js --address-file <file> --state-file <file> [--job <file>]";

async function main(argv, env) {
  const options = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!["--address-file", "--state-file", "--job"].includes(argv[i]) || !argv[i + 1]) throw new Refusal(USAGE);
    options[argv[i]] = argv[i + 1];
  }
  if (!options["--address-file"] || !options["--state-file"]) throw new Refusal(USAGE);
  const canary = env[STAND_IN_CANARY_ENV];
  if (!canary) throw new Refusal(`${STAND_IN_CANARY_ENV} is not set`);
  let job = null;
  if (Object.hasOwn(options, "--job")) {
    try {
      job = readJob(options["--job"]);
    } catch (error) {
      // What job.js says of a file that is no job is in its own words, with nothing of the file.
      throw new Refusal(error.message);
    }
  }
  const provider = await startStandInProvider({ canary, stateFile: options["--state-file"], job });
  // Its address is written once it listens, and not over a file that is there.
  writeFileSync(options["--address-file"], `${provider.address}\n`, { flag: "wx", mode: 0o600 });
  // A provider that was shut with a request that was not over did not leave its last state:
  // that is said, and it ends with 1.
  const stop = () =>
    provider.close().then((last) => {
      if (!last)
        console.error("the stand-in provider was shut with a request that was not over: its state is not its last");
      process.exit(last ? 0 : 1);
    });
  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href)
  main(process.argv.slice(2), process.env).catch((error) => {
    console.error(saidOf(error));
    process.exit(2);
  });
