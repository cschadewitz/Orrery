/**
 * What the memory benchmark asks GitHub for the gate's history (#1392, step 5: "The job's
 * evidence" in docs/performance/memory-benchmark/CREDENTIALS.md): the runs the schedule
 * started, the artifacts listed under a run, an artifact's archive, and the lock at a commit.
 *
 * This file asks and fetches, and judges nothing: what a listing or an archive means is
 * history.js's to say. `fetch` is given to it, so it is tried on answers that are made up.
 *
 * **Everything is fetched within a limit, held while it is read.** An answer's size is not
 * taken from what the answer says of itself. Its body is read in pieces, and no more than the
 * limit and one byte is kept of it: a listing that is larger is a failure, and an archive or a
 * lock that is larger is one that was not got.
 *
 * **The token goes to the API and nowhere else.** GitHub answers a request for an archive
 * with another address. That address is fetched without the token, has to be an `https` one,
 * and is not followed further.
 *
 * **What it throws says a stage and a code, and nothing of an answer.** An answer's text can
 * hold anything. `NotAnswered` carries which of the four things was asked (`ASKED`) and a
 * code of a fixed list (sandbox/stopped.js): the system's where a connection failed, and
 * `FAILED` where GitHub answered with anything but what was asked for.
 */
import { SCHEDULED_REF, SCHEDULED_WORKFLOW } from "./qualify.js";
import { HISTORY_EVENT } from "./history.js";
import { Stopped } from "./sandbox/stopped.js";

/** The four things that are asked: one of these is said where one was not answered. */
export const ASKED = ["runs", "artifacts", "archive", "lock"];

/** The most of a listing that is read, and the most of a lock. */
export const LISTING_BYTES = 8 * 1024 * 1024;
export const LOCK_BYTES = 16 * 1024 * 1024;
/** The most runs that are asked for at once: one page of GitHub's. */
export const RUNS_AT_MOST = 100;

/** Where the lock of the benchmark's agents is in the repository (install-agents.js `LOCK_DIR`). */
export const LOCK_PATH = "tools/benchmarks/memory/agents-lock/lock.json";

const API = "https://api.github.com";
const BRANCH = SCHEDULED_REF.replace("refs/heads/", "");
const WORKFLOW_FILE = SCHEDULED_WORKFLOW.split("/").at(-1);

/** GitHub did not answer what was asked: `stopped` is `{ stage, code }`, the stage one of `ASKED`. */
export class NotAnswered extends Stopped {
  constructor(asked, error) {
    super(ASKED, asked, error);
    this.name = "NotAnswered";
  }
}
const failed = () => Object.assign(new Error("not what was asked for"), { code: "FAILED" });
/** The code of an error `fetch` threw: its own, or that of what caused it. */
const codeOf = (error) => ({ code: error?.code ?? error?.cause?.code });

/**
 * The body of `answer` as bytes, where it is at most `limit` bytes, and null where it is more.
 * No more than `limit + 1` bytes are kept, and a body that is more is not read to its end.
 */
export async function bodyAtMost(answer, limit) {
  if (!Number.isSafeInteger(limit) || limit < 0) throw new TypeError("a limit is a whole number of bytes");
  if (answer.body === null) return Buffer.alloc(0);
  const reader = answer.body.getReader();
  const chunks = [];
  let kept = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return Buffer.concat(chunks, kept);
      const piece = value.subarray(0, limit + 1 - kept);
      kept += piece.length;
      if (kept > limit) return null;
      chunks.push(piece);
    }
  } finally {
    // Ends the download where it was left before its end. A body that cannot be ended was ended.
    await reader.cancel().catch(() => {});
  }
}

/**
 * GitHub's API for `repository`, as far as the history needs it. `token` may read the
 * repository's runs and contents. `fetch` is the platform's where none is given, and `url` is
 * GitHub's own where none is given. Each call throws `NotAnswered` where it was not answered.
 */
export function githubApi({ repository, token, url = API, fetch = globalThis.fetch }) {
  // An owner and a name, as GitHub has them: neither is a step in a path.
  if (typeof repository !== "string" || !/^[A-Za-z0-9][A-Za-z0-9-]*\/(?!\.{1,2}$)[A-Za-z0-9_.-]+$/.test(repository))
    throw new TypeError("no repository was named");
  if (typeof token !== "string" || token.length === 0) throw new TypeError("no token was given");
  let base;
  try {
    base = new URL(url);
  } catch {
    base = null;
  }
  if (base === null || base.protocol !== "https:" || base.username !== "" || base.password !== "")
    throw new TypeError("GitHub's API is asked at an https address");
  const root = `${base.origin}${base.pathname.replace(/\/+$/, "")}/repos/${repository}`;
  const headers = (accept) => ({
    accept,
    authorization: `Bearer ${token}`,
    "x-github-api-version": "2022-11-28",
    "user-agent": "orca-memory-benchmark",
  });

  /** What the API answers for `path`, never following it elsewhere. */
  const ask = async (asked, path, accept = "application/vnd.github+json") => {
    try {
      return await fetch(`${root}${path}`, { headers: headers(accept), redirect: "manual" });
    } catch (error) {
      throw new NotAnswered(asked, codeOf(error));
    }
  };
  /** A listing: the JSON of a 200, within `LISTING_BYTES`. */
  const listing = async (asked, path) => {
    const answer = await ask(asked, path);
    try {
      if (answer.status !== 200) throw failed();
      const bytes = await bodyAtMost(answer, LISTING_BYTES);
      if (bytes === null) throw failed();
      const text = bytes.toString("utf8");
      let listed;
      try {
        listed = JSON.parse(text);
      } catch {
        listed = null;
      }
      // What is listed in it, and whether that is a list, is asked by what asked for the listing.
      if (listed === null) throw failed();
      return listed;
    } catch (error) {
      throw error instanceof NotAnswered ? error : new NotAnswered(asked, codeOf(error));
    }
  };

  return {
    /**
     * The latest `count` completed runs of the scheduled workflow on the main branch that the
     * schedule started, as GitHub lists them. Whether each is such a run is history.js's to say.
     */
    async runs(count) {
      if (!Number.isSafeInteger(count) || count < 1 || count > RUNS_AT_MOST)
        throw new TypeError(`runs are asked for ${RUNS_AT_MOST} at most at once`);
      const listed = await listing(
        "runs",
        `/actions/workflows/${encodeURIComponent(WORKFLOW_FILE)}/runs?branch=${encodeURIComponent(BRANCH)}&event=${HISTORY_EVENT}&status=completed&per_page=${count}`,
      );
      if (!Array.isArray(listed.workflow_runs) || listed.workflow_runs.length > count)
        throw new NotAnswered("runs", failed());
      return listed.workflow_runs;
    },

    /** Every artifact listed under the run `id`. A run with more than one page of them is not answered. */
    async artifacts(id) {
      if (!Number.isSafeInteger(id) || id < 1) throw new TypeError("a run is asked for by its id");
      const listed = await listing("artifacts", `/actions/runs/${id}/artifacts?per_page=100`);
      if (!Array.isArray(listed.artifacts) || listed.total_count !== listed.artifacts.length)
        throw new NotAnswered("artifacts", failed());
      return listed.artifacts;
    },

    /**
     * The archive of the artifact `id` as bytes, or null where it is more than `limit` bytes.
     * The API answers with another address, and the archive is fetched from there without
     * the token.
     */
    async archive(id, limit) {
      if (!Number.isSafeInteger(id) || id < 1) throw new TypeError("an artifact is asked for by its id");
      const answer = await ask("archive", `/actions/artifacts/${id}/zip`);
      await answer.body?.cancel().catch(() => {});
      let where;
      try {
        where = new URL(answer.headers.get("location"));
      } catch {
        where = null;
      }
      if (answer.status !== 302 || where === null || where.protocol !== "https:")
        throw new NotAnswered("archive", failed());
      let served;
      try {
        served = await fetch(where.href, { redirect: "error" });
      } catch (error) {
        throw new NotAnswered("archive", codeOf(error));
      }
      try {
        if (served.status !== 200) throw failed();
        return await bodyAtMost(served, limit);
      } catch (error) {
        throw new NotAnswered("archive", codeOf(error));
      }
    },

    /**
     * The bytes of the agents' lock at the commit `sha`, or null where the repository has no
     * such file at that commit or it is more than `LOCK_BYTES`.
     */
    async lock(sha) {
      if (typeof sha !== "string" || !/^[0-9a-f]{40}$/.test(sha))
        throw new TypeError("a commit is asked for by its SHA");
      const answer = await ask("lock", `/contents/${LOCK_PATH}?ref=${sha}`, "application/vnd.github.raw+json");
      try {
        if (answer.status === 404) {
          await answer.body?.cancel().catch(() => {});
          return null;
        }
        if (answer.status !== 200) throw failed();
        return await bodyAtMost(answer, LOCK_BYTES);
      } catch (error) {
        throw new NotAnswered("lock", codeOf(error));
      }
    },
  };
}
