/**
 * A stand-in for a provider's host (#1392, "How each claim is checked" in
 * docs/performance/memory-benchmark/CREDENTIALS.md): what a stand-in proxy (provider-proxy.js
 * `--stand-in-host`) has for an upstream when a job is run the way the scheduled job is, with
 * no key. It is a process of its own on this machine's loopback, as a provider is a host of its
 * own: it knows nothing of the run, the task or the harness.
 *
 *   node tools/benchmarks/memory/stand-in/provider.js --address-file <file> --state-file <file>
 *
 * It listens on a port of 127.0.0.1 the system picks and writes `http://127.0.0.1:<port>` to
 * `--address-file` when it does. It answers the Messages calls a proxy forwards
 * (`POST /v1/messages`, as a body or as a stream, and `POST /v1/messages/count_tokens`), and
 * anything else is a 404. What answers is the stand-in model (model.js) with no task: it
 * names the model the call asked for, as a provider does, counts a token for every four
 * characters, and for a step of the benchmark's workflows writes the files ORCA's prompt asks
 * the step to deliver, and nothing of any task. So ORCA's run comes to its end and the task's
 * own checks fail: what a run through it shows is the way a call takes, what the proxy makes
 * of it and what it counts, and nothing about a model.
 *
 * It keeps a count of what reached it and writes it to `--state-file` after every call (mode
 * 600): the calls by path, and under `keys` how many calls carried the canary where a key
 * goes, how many carried something else and how many nothing. The canary is read from
 * `ORCA_MEMORY_BENCH_STAND_IN_CANARY`, the variable a stand-in proxy reads it from, and has to
 * have its shape. Neither the canary nor anything of a call is written or logged. It ends on
 * SIGTERM or SIGINT.
 */
import { timingSafeEqual } from "node:crypto";
import { once } from "node:events";
import { writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { STAND_IN_CANARY, STAND_IN_CANARY_ENV } from "../provider-proxy.js";
import { standInModel } from "./model.js";

const MAX_BODY_BYTES = 32 * 1024 * 1024;

/**
 * Start the stand-in provider. `canary` is what a call has to carry as its key to be counted
 * as one that did; `stateFile`, when given, is where the counts are written after every call.
 * Returns `{ address, state(), close() }`.
 */
export async function startStandInProvider({ canary, stateFile = null }) {
  if (typeof canary !== "string" || !STAND_IN_CANARY.test(canary))
    throw new Error("a stand-in provider is given a canary (orca-canary- and 32 hex digits)");
  const expected = Buffer.from(canary);
  // The stand-in model of a task with no request: no step has any work, and none fails.
  const model = standInModel({ task: { requests: [] }, seed: 0, root: undefined, asAsked: true });
  const counts = { calls: {}, keys: { canary: 0, other: 0, none: 0 }, notFound: 0 };
  const state = () => structuredClone(counts);
  const save = () => {
    if (stateFile) writeFileSync(stateFile, `${JSON.stringify(state(), null, 2)}\n`, { mode: 0o600 });
  };

  const server = createServer(async (req, res) => {
    const json = (status, body) => {
      const text = JSON.stringify(body);
      res.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(text) });
      res.end(text);
    };
    try {
      const chunks = [];
      let bytes = 0;
      for await (const chunk of req) {
        bytes += chunk.length;
        if (bytes > MAX_BODY_BYTES) throw new Error("too large");
        chunks.push(chunk);
      }
      const path = new URL(req.url, "http://stand-in").pathname;
      if (req.method !== "POST" || !["/v1/messages", "/v1/messages/count_tokens"].includes(path)) {
        counts.notFound += 1;
        return json(404, { type: "error", error: { type: "not_found_error", message: "not found" } });
      }
      const key = req.headers["x-api-key"];
      const given = typeof key === "string" ? Buffer.from(key) : null;
      const which =
        given === null
          ? "none"
          : given.length === expected.length && timingSafeEqual(given, expected)
            ? "canary"
            : "other";
      counts.keys[which] += 1;
      counts.calls[path] = (counts.calls[path] ?? 0) + 1;

      const body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
      const answer = model.handle({ requestIndex: 0, path, body });
      if (!answer.events) return json(answer.status, answer.body);
      res.writeHead(answer.status, { "content-type": "text/event-stream" });
      for (const { event, data } of answer.events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
      res.end();
    } catch {
      if (!res.headersSent)
        json(400, { type: "error", error: { type: "invalid_request_error", message: "not a call" } });
      else res.destroy();
    } finally {
      save();
    }
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  save();
  return {
    address: `http://127.0.0.1:${server.address().port}`,
    state,
    async close() {
      server.closeAllConnections();
      server.close();
      await once(server, "close");
      save();
    },
  };
}

async function main(argv, env) {
  const { values } = parseArgs({
    args: argv,
    options: { "address-file": { type: "string" }, "state-file": { type: "string" } },
  });
  if (!values["address-file"] || !values["state-file"])
    throw new Error("usage: node stand-in/provider.js --address-file <file> --state-file <file>");
  const canary = env[STAND_IN_CANARY_ENV];
  delete env[STAND_IN_CANARY_ENV];
  if (!canary) throw new Error(`${STAND_IN_CANARY_ENV} is not set`);
  const provider = await startStandInProvider({ canary, stateFile: values["state-file"] });
  writeFileSync(values["address-file"], `${provider.address}\n`, { flag: "wx", mode: 0o600 });
  const stop = () => provider.close().then(() => process.exit(0));
  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href)
  main(process.argv.slice(2), process.env).catch((error) => {
    console.error(error.message);
    process.exit(2);
  });
