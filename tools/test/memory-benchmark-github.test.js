/**
 * What the memory benchmark asks GitHub for the gate's history (#1392, step 5):
 * tools/benchmarks/memory/github.js. GitHub is stood in for by a function in place of
 * `fetch` that answers from a table of addresses and writes down what it was asked. Nothing
 * here opens a connection, and no answer is of a run. Nothing here asks jq.
 */
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import {
  ASKED,
  LISTING_BYTES,
  LOCK_BYTES,
  LOCK_PATH,
  NotAnswered,
  RUNS_AT_MOST,
  bodyAtMost,
  githubApi,
} from "../benchmarks/memory/github.js";
import { LOCK_DIR } from "../benchmarks/memory/install-agents.js";

const here = dirname(fileURLToPath(import.meta.url));
const REPOSITORY = "someone/Some.Repo";
const TOKEN = "token-MARKER-4c1d7e90";
const MARKER = "MARKER-b83a55f1";
const REPO = `https://api.github.com/repos/${REPOSITORY}`;
const SHA = "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4";

/** GitHub: `routes` is what each address answers, as a function that makes the answer anew. */
function github(routes) {
  const calls = [];
  const fetch = async (url, options = {}) => {
    calls.push({ url, headers: options.headers ?? null, redirect: options.redirect });
    const route = routes[url];
    const answer = route === undefined ? new Response(`{"message": "${MARKER}"}`, { status: 404 }) : route();
    if (answer instanceof Error) throw answer;
    return answer;
  };
  return { fetch, calls, api: githubApi({ repository: REPOSITORY, token: TOKEN, fetch }) };
}
const json =
  (value, status = 200) =>
  () =>
    new Response(JSON.stringify(value), { status });
const bytes =
  (buffer, status = 200) =>
  () =>
    new Response(buffer, { status });
const moved = (location) => () => new Response(null, { status: 302, headers: location ? { location } : {} });
const unreachable = (code) => () => Object.assign(new TypeError(`fetch failed ${MARKER}`), { cause: { code } });
/** What an ask was stopped with: `{ stage, code }`, or `answered` where it was not stopped. */
const stopped = async (ask) => {
  try {
    await ask();
  } catch (error) {
    expect(error).toBeInstanceOf(NotAnswered);
    expect(error.message).toBe(`stopped at "${error.stopped.stage}" (${error.stopped.code})`);
    expect(`${error.message} ${error.stack} ${JSON.stringify(error)}`).not.toContain(MARKER);
    expect(error.cause).toBeUndefined();
    return error.stopped;
  }
  return "answered";
};
/** A body of `pieces` pieces of `size` bytes, which counts the pieces taken and whether it was ended. */
function pieces(count, size) {
  const seen = { taken: 0, ended: false };
  const body = new ReadableStream(
    {
      pull(controller) {
        if (seen.taken === count) return controller.close();
        seen.taken++;
        controller.enqueue(new Uint8Array(size).fill(65));
      },
      cancel() {
        seen.ended = true;
      },
    },
    { highWaterMark: 0 },
  );
  return { answer: new Response(body), seen };
}

describe("memory benchmark: an answer read up to a limit", () => {
  it("keeps the whole of a body within the limit, and nothing of one that is more", async () => {
    expect(await bodyAtMost(new Response(Buffer.from("12345678")), 8)).toEqual(Buffer.from("12345678"));
    expect(await bodyAtMost(new Response(Buffer.from("12345678")), 9)).toEqual(Buffer.from("12345678"));
    expect(await bodyAtMost(new Response(Buffer.from("123456789")), 8)).toBeNull();
    expect(await bodyAtMost(new Response(Buffer.alloc(0)), 0)).toEqual(Buffer.alloc(0));
    expect(await bodyAtMost(new Response(Buffer.from("1")), 0)).toBeNull();
    expect(await bodyAtMost(new Response(null, { status: 204 }), 8)).toEqual(Buffer.alloc(0));
    const whole = pieces(3, 4);
    expect(await bodyAtMost(whole.answer, 12)).toEqual(Buffer.alloc(12, 65));
    for (const limit of [-1, 1.5, Number.NaN, "8", undefined])
      await expect(bodyAtMost(new Response("x"), limit)).rejects.toThrow("a limit is a whole number of bytes");
  });

  it("does not read a body that is more than the limit to its end", async () => {
    // A hundred pieces of four bytes, and a limit of eight: the third piece shows it is more.
    const long = pieces(100, 4);
    expect(await bodyAtMost(long.answer, 8)).toBeNull();
    expect(long.seen.taken).toBeLessThanOrEqual(4);
    expect(long.seen.ended).toBe(true);
    // One piece that is far more than the limit: no more of it is kept than the limit and a byte.
    const wide = pieces(1, 1024 * 1024);
    expect(await bodyAtMost(wide.answer, 8)).toBeNull();
    expect(wide.seen.ended).toBe(true);
  });
});

describe("memory benchmark: what GitHub is asked for the history", () => {
  const RUNS = `${REPO}/actions/workflows/memory-benchmark.yml/runs?branch=main&event=schedule&status=completed&per_page=3`;
  const ARTIFACTS = `${REPO}/actions/runs/46654791303/artifacts?per_page=100`;
  const ZIP = `${REPO}/actions/artifacts/15573254474/zip`;
  const SERVED = "https://blobs.example.invalid/archive?sig=abc";
  const LOCK = `${REPO}/contents/${LOCK_PATH}?ref=${SHA}`;

  it("is asked of one repository, with a token, at an https address", () => {
    const of = (more) => () => githubApi({ repository: REPOSITORY, token: TOKEN, fetch: async () => null, ...more });
    expect(of({})).not.toThrow();
    for (const repository of [
      undefined,
      "",
      "someone",
      "someone/",
      "/Some.Repo",
      "someone/..",
      "a/b/c",
      "some one/x",
      7,
    ])
      expect(of({ repository })).toThrow("no repository was named");
    for (const token of [undefined, "", 7, null]) expect(of({ token })).toThrow("no token was given");
    for (const url of [
      "http://api.github.com",
      "ftp://api.github.com",
      "api.github.com",
      "",
      "https://user:pw@api.github.com",
    ])
      expect(of({ url })).toThrow("GitHub's API is asked at an https address");
    expect(ASKED).toEqual(["runs", "artifacts", "archive", "lock"]);
  });

  it("asks for the runs the schedule started on the main branch, and for no others", async () => {
    const listed = [{ id: 3 }, { id: 2 }, { id: 1 }];
    const { api, calls } = github({ [RUNS]: json({ total_count: 40, workflow_runs: listed }) });
    expect(await api.runs(3)).toEqual(listed);
    expect(calls).toEqual([
      {
        url: RUNS,
        headers: {
          accept: "application/vnd.github+json",
          authorization: `Bearer ${TOKEN}`,
          "x-github-api-version": "2022-11-28",
          "user-agent": "orca-memory-benchmark",
        },
        redirect: "manual",
      },
    ]);
    for (const count of [0, -1, 1.5, RUNS_AT_MOST + 1, "3", undefined])
      await expect(api.runs(count)).rejects.toThrow("runs are asked for 100 at most at once");
    expect(calls).toHaveLength(1);
    // Another API than GitHub's own, with a path of its own, is asked under that path.
    const hosted = [];
    const other = githubApi({
      repository: REPOSITORY,
      token: TOKEN,
      url: "https://github.example.invalid/api/v3/",
      fetch: async (url) => (hosted.push(url), json({ workflow_runs: [] })()),
    });
    expect(await other.runs(1)).toEqual([]);
    expect(hosted).toEqual([
      `https://github.example.invalid/api/v3/repos/${REPOSITORY}/actions/workflows/memory-benchmark.yml/runs?branch=main&event=schedule&status=completed&per_page=1`,
    ]);
  });

  it("takes for a listing only a 200 that is an object of JSON within the limit, with what was asked for", async () => {
    const FAILED = { stage: "runs", code: "FAILED" };
    for (const [what, route] of Object.entries({
      "not found": undefined,
      "a 500": json({ workflow_runs: [] }, 500),
      "a 304": () => new Response(null, { status: 304 }),
      "moved elsewhere": moved("https://elsewhere.example.invalid/runs"),
      "not JSON": bytes(Buffer.from(`<html>${MARKER}`)),
      "a list": json([{ workflow_runs: [] }]),
      "no JSON at all": json(null),
      "no runs": json({ total_count: 0 }),
      "runs that are no list": json({ workflow_runs: { [MARKER]: 1 } }),
      "more runs than were asked for": json({ workflow_runs: [1, 2, 3, 4] }),
      "larger than is read": bytes(
        Buffer.concat([
          Buffer.from('{"workflow_runs": [], "x": "'),
          Buffer.alloc(LISTING_BYTES, 65),
          Buffer.from('"}'),
        ]),
      ),
    })) {
      const { api, calls } = github(route ? { [RUNS]: route } : {});
      expect([what, await stopped(() => api.runs(3))]).toEqual([what, FAILED]);
      // It was asked once, and followed nowhere.
      expect(calls.map((call) => call.url)).toEqual([RUNS]);
    }
    // Where GitHub could not be reached, the system's code is kept, and nothing else of the error.
    const down = github({ [RUNS]: unreachable("ECONNREFUSED") });
    expect(await stopped(() => down.api.runs(3))).toEqual({ stage: "runs", code: "ECONNREFUSED" });
    const odd = github({ [RUNS]: unreachable(MARKER) });
    expect(await stopped(() => odd.api.runs(3))).toEqual({ stage: "runs", code: "OTHER" });
  });

  it("lists every artifact under a run, or is not answered", async () => {
    const listed = [
      { id: 15573254474, name: "memory-benchmark" },
      { id: 15573254475, name: "coverage" },
    ];
    const { api, calls } = github({ [ARTIFACTS]: json({ total_count: 2, artifacts: listed }) });
    expect(await api.artifacts(46654791303)).toEqual(listed);
    expect(calls.map((call) => [call.url, call.headers.authorization, call.redirect])).toEqual([
      [ARTIFACTS, `Bearer ${TOKEN}`, "manual"],
    ]);
    expect(await github({ [ARTIFACTS]: json({ total_count: 0, artifacts: [] }) }).api.artifacts(46654791303)).toEqual(
      [],
    );
    const FAILED = { stage: "artifacts", code: "FAILED" };
    // A run with more artifacts than one answer lists: what was not seen cannot be judged.
    for (const answer of [
      { total_count: 101, artifacts: listed },
      { artifacts: listed },
      { total_count: 2 },
      { total_count: "2", artifacts: listed },
    ])
      expect(await stopped(() => github({ [ARTIFACTS]: json(answer) }).api.artifacts(46654791303))).toEqual(FAILED);
    expect(await stopped(() => github({}).api.artifacts(46654791303))).toEqual(FAILED);
    for (const id of ["46654791303", 0, -1, 1.5, undefined])
      await expect(api.artifacts(id)).rejects.toThrow("a run is asked for by its id");
  });

  it("fetches an archive from where the API says, without the token, and within the limit", async () => {
    const zip = Buffer.from(`PK an archive's bytes ${"x".repeat(100)}`);
    const { api, calls } = github({ [ZIP]: moved(SERVED), [SERVED]: bytes(zip) });
    expect(await api.archive(15573254474, zip.length)).toEqual(zip);
    expect(calls).toEqual([
      { url: ZIP, headers: expect.objectContaining({ authorization: `Bearer ${TOKEN}` }), redirect: "manual" },
      // The address the API gave: no header of this side's goes with it, and it is followed no further.
      { url: SERVED, headers: null, redirect: "error" },
    ]);
    // One byte less than the archive is not enough: it is not got.
    expect(await api.archive(15573254474, zip.length - 1)).toBeNull();
    expect(await api.archive(15573254474, 0)).toBeNull();
    for (const id of ["15573254474", 0, undefined])
      await expect(api.archive(id, 8)).rejects.toThrow("an artifact is asked for by its id");
  });

  it("is not answered where the API gives no https address for an archive, or the address gives none", async () => {
    const FAILED = { stage: "archive", code: "FAILED" };
    const zip = Buffer.from("PK");
    for (const [what, route] of Object.entries({
      "the archive itself, from the API": bytes(zip),
      "the archive itself, with an address": () => new Response(zip, { status: 200, headers: { location: SERVED } }),
      "moved for good": () => new Response(null, { status: 301, headers: { location: SERVED } }),
      "moved for now, in another way": () => new Response(null, { status: 307, headers: { location: SERVED } }),
      "no address": moved(null),
      "an address that is not https": moved("http://blobs.example.invalid/archive"),
      "an address that is none": moved("//"),
      "a file": moved("file:///etc/hostname"),
      gone: json({ message: MARKER }, 410),
      "not found": undefined,
    })) {
      const { api, calls } = github({ ...(route ? { [ZIP]: route } : {}), [SERVED]: bytes(zip) });
      expect([what, await stopped(() => api.archive(15573254474, 8))]).toEqual([what, FAILED]);
      // Nothing but the API was asked, so the token went nowhere else and nothing was fetched.
      expect(calls.map((call) => call.url)).toEqual([ZIP]);
    }
    for (const [what, served, code] of [
      ["refused", bytes(Buffer.from(MARKER), 403), "FAILED"],
      ["moved again", unreachable(undefined), "OTHER"],
      ["not reached", unreachable("ETIMEDOUT"), "ETIMEDOUT"],
    ]) {
      const { api, calls } = github({ [ZIP]: moved(SERVED), [SERVED]: served });
      expect([what, await stopped(() => api.archive(15573254474, 8))]).toEqual([what, { stage: "archive", code }]);
      expect(calls.filter((call) => call.headers !== null).map((call) => call.url)).toEqual([ZIP]);
    }
  });

  it("gets the bytes of the lock at a commit, or says there is none", async () => {
    // Where the lock is in the repository is where install-agents.js keeps it.
    expect(LOCK_PATH).toBe(relative(join(here, "../.."), join(LOCK_DIR, "lock.json")).replaceAll("\\", "/"));
    const lock = Buffer.from('{\r\n  "lockfileVersion": 3,\n  "packages": {}\n}\n\n');
    const { api, calls } = github({ [LOCK]: bytes(lock) });
    // The bytes as they are served: nothing is decoded, parsed or written again.
    expect(await api.lock(SHA)).toEqual(lock);
    expect(calls.map((call) => [call.url, call.headers.accept, call.headers.authorization, call.redirect])).toEqual([
      [LOCK, "application/vnd.github.raw+json", `Bearer ${TOKEN}`, "manual"],
    ]);
    // No such file at that commit: there is no lock, which is an answer.
    expect(await github({}).api.lock(SHA)).toBeNull();
    // One that is larger than is read is not got.
    expect(await github({ [LOCK]: bytes(Buffer.alloc(LOCK_BYTES + 1, 65)) }).api.lock(SHA)).toBeNull();
    expect(await github({ [LOCK]: bytes(Buffer.alloc(LOCK_BYTES, 65)) }).api.lock(SHA)).toHaveLength(LOCK_BYTES);
    // Anything else is not an answer, and is not taken for "no lock".
    for (const route of [bytes(lock, 403), bytes(lock, 500), moved(SERVED), () => new Response(null, { status: 304 })])
      expect(await stopped(() => github({ [LOCK]: route }).api.lock(SHA))).toEqual({ stage: "lock", code: "FAILED" });
    expect(await stopped(() => github({ [LOCK]: unreachable("ECONNRESET") }).api.lock(SHA))).toEqual({
      stage: "lock",
      code: "ECONNRESET",
    });
    // A commit is asked for by its whole SHA, and by nothing that could name another place.
    for (const sha of ["main", SHA.slice(0, 39), `${SHA}0`, SHA.toUpperCase(), `${SHA.slice(0, 38)}/x`, "", undefined])
      await expect(api.lock(sha)).rejects.toThrow("a commit is asked for by its SHA");
    expect(calls).toHaveLength(1);
  });
});
