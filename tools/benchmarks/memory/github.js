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
 * **Everything is asked within a time, from the asking to the last byte of the answer.** A
 * limit in bytes is no limit in time: an answer can begin and never end. Each of the four
 * things has one deadline (`ASK_MS`, and `ARCHIVE_MS` for an archive, which is asked at two
 * addresses under the one deadline). It covers waiting for the answer's headers and reading
 * its body, and does not rest on `fetch` or the body heeding a signal: what is waited for is
 * left where the time is over. That is `NotAnswered` with the code `ETIMEDOUT`, as where the
 * system gave up, and is never a finding about a run.
 *
 * **No answer's body is left unread and open.** A body that is not read to its end, because
 * the answer was not what was asked for, was larger than is read, or was late, is cancelled,
 * so that nothing of it is read and the connection can be let go of.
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
/** How long a listing or a lock may take, and an archive, in milliseconds: headers and body. */
export const ASK_MS = 60 * 1000;
export const ARCHIVE_MS = 5 * 60 * 1000;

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

const isTime = (ms) => Number.isSafeInteger(ms) && ms > 0;

/**
 * A deadline `ms` milliseconds from now: `{ signal, within(promise), end() }`. `signal` is
 * aborted when the time is over. `within(promise)` is `promise`, or a rejection with the code
 * `ETIMEDOUT` where the time is over first, whether or not what was waited for heeds the
 * signal. `end()` puts the clock away, and is called when what was asked is over.
 */
export function deadline(ms) {
  if (!isTime(ms)) throw new TypeError("a deadline is a whole number of milliseconds");
  const controller = new AbortController();
  const late = Object.assign(new Error("not answered in time"), { code: "ETIMEDOUT" });
  let timer;
  const over = new Promise((_, reject) => {
    timer = setTimeout(() => {
      controller.abort(late);
      reject(late);
    }, ms);
  });
  // Nothing may be waiting on it when the time is over.
  over.catch(() => {});
  return {
    signal: controller.signal,
    within: (promise) => Promise.race([promise, over]),
    end: () => clearTimeout(timer),
  };
}

/** Lets go of `answer`'s body unread, waiting for that no longer than `within` allows. */
async function letGo(answer, within) {
  try {
    // A body that was read to its end, or is being read, cannot be cancelled here, and need not be.
    await within(answer.body.cancel());
  } catch {
    // An answer with no body, or a body that cannot be ended: there is nothing more to let go of.
  }
}

/**
 * The body of `answer` as bytes, where it is at most `limit` bytes, and null where it is more.
 * No more than `limit + 1` bytes are kept, and a body that is more is not read to its end.
 * `within` is a deadline's (`deadline`): each piece is waited for no longer than it allows,
 * and where the time is over the body is ended and its rejection is thrown.
 */
export async function bodyAtMost(answer, limit, within = (promise) => promise) {
  if (!Number.isSafeInteger(limit) || limit < 0) throw new TypeError("a limit is a whole number of bytes");
  if (answer.body === null) return Buffer.alloc(0);
  const reader = answer.body.getReader();
  const chunks = [];
  let kept = 0;
  try {
    for (;;) {
      const { done, value } = await within(reader.read());
      if (done) return Buffer.concat(chunks, kept);
      const piece = value.subarray(0, limit + 1 - kept);
      kept += piece.length;
      if (kept > limit) return null;
      chunks.push(piece);
    }
  } finally {
    // Ends the download where it was left before its end. A body that cannot be ended was ended.
    try {
      await within(reader.cancel());
    } catch {
      // It was asked to end, and is not waited for.
    }
  }
}

/**
 * GitHub's API for `repository`, as far as the history needs it. `token` may read the
 * repository's runs and contents. `fetch` is the platform's where none is given, and `url` is
 * GitHub's own where none is given. `askMs` and `archiveMs` are how long one ask may take
 * (`ASK_MS`, `ARCHIVE_MS`). Each call throws `NotAnswered` where it was not answered.
 */
export function githubApi({
  repository,
  token,
  url = API,
  fetch = globalThis.fetch,
  askMs = ASK_MS,
  archiveMs = ARCHIVE_MS,
}) {
  // An owner and a name, as GitHub has them: neither is a step in a path.
  if (typeof repository !== "string" || !/^[A-Za-z0-9][A-Za-z0-9-]*\/(?!\.{1,2}$)[A-Za-z0-9_.-]+$/.test(repository))
    throw new TypeError("no repository was named");
  if (typeof token !== "string" || token.length === 0) throw new TypeError("no token was given");
  if (!isTime(askMs) || !isTime(archiveMs)) throw new TypeError("a deadline is a whole number of milliseconds");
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
    "user-agent": "orrery-memory-benchmark",
  });

  /**
   * What `asking(timed, answers)` gives, within `ms` from now. `timed` is the deadline
   * (`deadline`), and every answer that is got is put in `answers`: whatever happens, each
   * one's body is let go of and the clock is put away. What stops it is `NotAnswered`.
   */
  const answered = async (asked, ms, asking) => {
    const timed = deadline(ms);
    const answers = [];
    try {
      return await asking(timed, answers);
    } catch (error) {
      throw error instanceof NotAnswered ? error : new NotAnswered(asked, codeOf(error));
    } finally {
      for (const answer of answers) await letGo(answer, timed.within);
      timed.end();
    }
  };
  /**
   * What `fetch` answers for `url`, within `timed`, put among `answers`. An answer that comes
   * after the time is over, from a `fetch` that did not heed the signal, is let go of as well.
   */
  const got = async (url, options, timed, answers) => {
    const asking = Promise.resolve().then(() => fetch(url, { ...options, signal: timed.signal }));
    let answer;
    try {
      answer = await timed.within(asking);
    } catch (error) {
      asking.then((late) => letGo(late, (promise) => promise)).catch(() => {});
      throw error;
    }
    answers.push(answer);
    return answer;
  };
  /** What the API answers for `path`, never following it elsewhere. */
  const ask = (path, timed, answers, accept = "application/vnd.github+json") =>
    got(`${root}${path}`, { headers: headers(accept), redirect: "manual" }, timed, answers);
  /** A listing: the JSON of a 200, within `LISTING_BYTES`. */
  const listing = (asked, path) =>
    answered(asked, askMs, async (timed, answers) => {
      const answer = await ask(path, timed, answers);
      if (answer.status !== 200) throw failed();
      const bytes = await bodyAtMost(answer, LISTING_BYTES, timed.within);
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
    });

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
      return answered("archive", archiveMs, async (timed, answers) => {
        const answer = await ask(`/actions/artifacts/${id}/zip`, timed, answers);
        let where;
        try {
          where = new URL(answer.headers.get("location"));
        } catch {
          where = null;
        }
        if (answer.status !== 302 || where === null || where.protocol !== "https:") throw failed();
        const served = await got(where.href, { redirect: "error" }, timed, answers);
        if (served.status !== 200) throw failed();
        return bodyAtMost(served, limit, timed.within);
      });
    },

    /**
     * The bytes of the agents' lock at the commit `sha`, or null where the repository has no
     * such file at that commit or it is more than `LOCK_BYTES`.
     */
    async lock(sha) {
      if (typeof sha !== "string" || !/^[0-9a-f]{40}$/.test(sha))
        throw new TypeError("a commit is asked for by its SHA");
      return answered("lock", askMs, async (timed, answers) => {
        const answer = await ask(
          `/contents/${LOCK_PATH}?ref=${sha}`,
          timed,
          answers,
          "application/vnd.github.raw+json",
        );
        if (answer.status === 404) return null;
        if (answer.status !== 200) throw failed();
        return bodyAtMost(answer, LOCK_BYTES, timed.within);
      });
    },
  };
}
