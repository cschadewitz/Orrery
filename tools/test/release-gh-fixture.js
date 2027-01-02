/**
 * The stand-in `gh` release-attach.test.js puts on PATH. The scripts under test call `gh` about 2,900
 * times in that file, and a Node program per call cost most of the file's time in Node startup. So one
 * worker thread answers every call, and `gh` itself is a small bash client. A worker, because the
 * tests run the scripts with spawnSync, which blocks the thread that calls it.
 */
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import { createServer } from "node:net";
import { resolve } from "node:path";
import { isMainThread, parentPort, Worker, workerData } from "node:worker_threads";

const WORKER = "orrery-release-gh";

class Failure extends Error {}
const fail = (message) => {
  throw new Failure(message);
};

// A tiny GitHub: releases, run artifacts and signed runs live in FAKE_STATE and change as the
// script writes. `workflow run` and every write are logged to FAKE_LOG. FAKE_PUBLISH_AT_READ=k
// publishes the release on the k-th read of `releases/ID` (before answering it), which is how
// a person publishing the draft mid-run looks to the script.
function answer(args, env, stdin, cwd) {
  const log = (entry) => fs.appendFileSync(env.FAKE_LOG, JSON.stringify(entry) + "\n");
  if (args[0] === "workflow") {
    log(args);
    return "";
  }
  const state = JSON.parse(fs.readFileSync(env.FAKE_STATE, "utf8"));
  if (args[0] === "run" && args[1] === "download") {
    const evidence = (state.evidence || {})[args[2]];
    if (!evidence) {
      fail("no artifact");
    }
    const dir = resolve(cwd, args[args.indexOf("--dir") + 1]);
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(dir + "/evidence.json", JSON.stringify(evidence));
    return "";
  }
  const save = () => fs.writeFileSync(env.FAKE_STATE, JSON.stringify(state));
  const x = args.indexOf("-X");
  const method = x < 0 ? "GET" : args[x + 1];
  const url = args.find((a) => a.startsWith("repos/") || a.startsWith("https://"));
  const path = url.replace(/^https:\/\/uploads\.github\.com\//, "").replace(/^repos\/o\/r\//, "");
  const input = () => {
    const i = args.indexOf("--input");
    return args[i + 1] === "-" ? stdin : fs.readFileSync(resolve(cwd, args[i + 1]));
  };
  if (env.FAKE_ERROR_PATH && new RegExp(env.FAKE_ERROR_PATH).test(path)) {
    fail("gh: Service Unavailable (HTTP 503)");
  }
  const byId = (id) => state.releases.find((r) => String(r.id) === id);
  let out;
  let m;
  if (
    method === "GET" &&
    args.includes("Accept: application/octet-stream") &&
    (m = path.match(/^releases\/assets\/(\d+)$/))
  ) {
    const asset = state.releases.flatMap((r) => r.assets).find((a) => String(a.id) === m[1]);
    if (!asset || asset.content === undefined) {
      fail("HTTP 404");
    }
    return asset.content;
  }
  if ((m = path.match(/^compare\/([0-9a-f]+)\.\.\.release\/\d+\.\d+$/))) {
    out = { status: (state.onLine || []).includes(m[1]) ? "ahead" : "diverged" };
  } else if ((m = path.match(/^rules\/branches\/release\/\d+\.\d+$/))) {
    const check = (context) => ({ context, integration_id: 15368 });
    out = state.unprotectedLine
      ? []
      : [
          { type: "pull_request" },
          { type: "non_fast_forward" },
          { type: "deletion" },
          {
            type: "required_status_checks",
            parameters: {
              strict_required_status_checks_policy: true,
              required_status_checks: [check("check (node 24)"), check("release line check")],
            },
          },
        ];
  } else if (method === "DELETE" && (m = path.match(/^releases\/assets\/(\d+)$/))) {
    for (const r of state.releases) r.assets = r.assets.filter((a) => String(a.id) !== m[1]);
    log(["delete", m[1]]);
    out = {};
  } else if (method === "POST" && (m = path.match(/^releases\/(\d+)\/assets\?name=(.+)$/))) {
    const r = byId(m[1]);
    const digest = "sha256:" + crypto.createHash("sha256").update(input()).digest("hex");
    state.nextAsset = (state.nextAsset || 1000) + 1;
    r.assets.push({ id: state.nextAsset, name: m[2], digest, content: input().toString() });
    log(["upload", m[1], m[2]]);
    out = {};
  } else if ((m = path.match(/^releases\/(\d+)$/))) {
    const r = byId(m[1]);
    if (!r) {
      fail("HTTP 404");
    }
    if (method === "PATCH") {
      const fields = {};
      args.forEach((a, i) => {
        if (a === "-f") {
          const [k, ...v] = args[i + 1].split("=");
          fields[k] = v.join("=");
        }
        if (a === "-F") {
          const [k, ...v] = args[i + 1].split("=");
          fields[k] = JSON.parse(v.join("="));
        }
      });
      Object.assign(r, args.includes("--input") ? JSON.parse(input().toString()) : fields);
      if (fields.draft === false) {
        r.published_at = "2026-11-21T22:00:00Z";
        state.tags[r.tag_name] = r.target_commitish;
        // As GitHub does: only an explicit make_latest moves Latest.
        if (fields.make_latest === "true") state.latest = r.id;
      }
      log(["patch", m[1], ...Object.keys(fields)]);
    } else {
      state.reads = (state.reads || 0) + 1;
      // FAKE_RENAME_AT_READ=k:ID:NAME renames asset ID on the k-th read, as a maintainer editing
      // the draft between two of the script's reads would.
      if (env.FAKE_LOG_READS) log(["read", m[1], state.reads]);
      const rename = (env.FAKE_RENAME_AT_READ || "").split(":");
      if (rename.length === 3 && String(state.reads) === rename[0])
        for (const a of r.assets) if (String(a.id) === rename[1]) a.name = rename[2];
      // FAKE_PUBLISH_DRAFT_AT_READ=k: a maintainer publishes the draft on the k-th read.
      if (String(state.reads) === env.FAKE_PUBLISH_DRAFT_AT_READ) {
        r.draft = false;
        r.published_at = "2026-11-21T22:00:00Z";
      }
      if (String(state.reads) === env.FAKE_PUBLISH_AT_READ) {
        r.draft = false;
        r.published_at = "2026-11-21T22:00:00Z";
      }
    }
    out = r;
  } else if (path === "releases/latest") {
    out = byId(String(state.latest));
  } else if ((m = path.match(/^git\/ref\/tags\/(.+)$/))) {
    if (state.tags[m[1]]) out = { object: { sha: state.tags[m[1]] } };
  } else if ((m = path.match(/^actions\/runs\/(\d+)$/))) {
    out = state.runs[m[1]];
    // A run still going for its first reads (wait-run polls it).
    const seq = (state.statusSeq || {})[m[1]];
    if (out && seq && seq.length) out = { ...out, status: seq.shift() };
  } else if ((m = path.match(/^actions\/runs\/(\d+)\/jobs/))) {
    if (state.runs[m[1]]) out = { jobs: (state.jobs || {})[m[1]] || [] };
  } else if ((m = path.match(/^contents\/tools\/deploy\/server-bundle\.py\?ref=([0-9a-f]{40})$/))) {
    // A release commit's server-bundle.py: it assembles linux-arm64 unless the state says not.
    const platforms = (state.noArm64Commits || []).includes(m[1])
      ? '"linux-x64": {}'
      : '"linux-x64": {},\n    "linux-arm64": {}';
    out = { content: Buffer.from("PLATFORMS = {\n    " + platforms + "\n}\n").toString("base64") };
  } else if ((m = path.match(/^commits\/(.+)$/))) {
    if (state.tags[m[1]]) out = { sha: state.tags[m[1]] };
  } else if ((m = path.match(/^releases\/tags\/(.+)$/))) {
    out = state.releases.find((r) => r.tag_name === m[1]);
  } else if (/^releases(\?|$)/.test(path)) {
    out = state.releases;
  } else if ((m = path.match(/^actions\/runs\/(\d+)\/artifacts/))) {
    out = { artifacts: state.artifacts[m[1]] || [] };
  } else if (path.startsWith("actions/workflows/release-upgrade-check.yml/runs")) {
    out = { workflow_runs: state.upgradeRuns || [] };
  } else if (path.startsWith("actions/workflows/windows-signed.yml/runs")) {
    out = { workflow_runs: state.signedRuns.map((id) => ({ id })) };
  }
  if (out === undefined) {
    fail("HTTP 404 " + path);
  }
  save();
  const json = JSON.stringify(out);
  const q = args.indexOf("--jq");
  return q < 0 ? json + "\n" : execFileSync("jq", ["-r", args[q + 1]], { input: json });
}

/**
 * A request is NUL-separated: a key, the working directory, the argument count, the arguments, the
 * FAKE_* variables as NAME=VALUE, an empty field, then stdin (JSON, so it holds no NUL) and a last NUL.
 * Returns undefined until all of it has arrived.
 */
function parseRequest(buffer) {
  if (buffer.at(-1) !== 0) return undefined;
  const fields = buffer.toString().split("\0");
  const [key, cwd, count] = fields;
  const args = fields.slice(3, 3 + Number(count));
  const end = fields.indexOf("", 3 + Number(count));
  // After the empty field: stdin, and the empty string that follows the last NUL.
  if (count === undefined || end < 0 || fields.length < end + 3) return undefined;
  const env = Object.fromEntries(
    fields.slice(3 + Number(count), end).map((entry) => {
      const at = entry.indexOf("=");
      return [entry.slice(0, at), entry.slice(at + 1)];
    }),
  );
  return { key, cwd, args, env, stdin: Buffer.from(fields[end + 1]) };
}

/** The reply is the exit status, one line for stderr (empty for none), then stdout as it is. */
function reply({ args, env, stdin, cwd }) {
  try {
    return Buffer.concat([Buffer.from("0\n\n"), Buffer.from(answer(args, env, stdin, cwd))]);
  } catch (error) {
    const message = error instanceof Failure ? error.message : `fake gh: ${error.stack ?? error}`;
    return Buffer.from(`1\n${message.replaceAll("\n", " | ")}\n`);
  }
}

if (!isMainThread && workerData?.kind === WORKER) {
  const server = createServer((socket) => {
    const chunks = [];
    socket.on("error", () => socket.destroy());
    socket.on("data", (chunk) => {
      chunks.push(chunk);
      const request = parseRequest(Buffer.concat(chunks));
      if (request) socket.end(request.key === workerData.key ? reply(request) : "1\nfake gh: wrong key\n");
    });
  });
  server.listen(0, "127.0.0.1", () => parentPort.postMessage(server.address().port));
}

// Builtins only, except `cat` for a reply's body. `--input -` is the one call that reads stdin.
const client = (port, key) => `#!/usr/bin/env bash
exec 3<>/dev/tcp/127.0.0.1/${port} || { echo "fake gh: its server is gone" >&2; exit 97; }
stdin=""
previous=""
for arg in "$@"; do
  [[ "$previous" == --input && "$arg" == - ]] && IFS= read -r -d '' stdin
  previous=$arg
done
{
  printf '%s\\0' ${key} "$PWD" "$#" "$@"
  for name in \${!FAKE_@}; do printf '%s=%s\\0' "$name" "\${!name}"; done
  printf '\\0%s\\0' "$stdin"
} >&3
IFS= read -r status <&3 && IFS= read -r message <&3 || { echo "fake gh: no answer" >&2; exit 97; }
[[ -z "$message" ]] || printf '%s\\n' "$message" >&2
[[ "$status" != 0 ]] || cat <&3
exit "$status"
`;

/** Starts the worker. `client` is the text of the `gh` program that asks it. */
export async function startReleaseGh() {
  const key = crypto.randomUUID();
  const worker = new Worker(new URL(import.meta.url), { workerData: { kind: WORKER, key } });
  const [port] = await once(worker, "message");
  worker.unref();
  return { client: client(port, key), stop: () => worker.terminate() };
}
