/**
 * Whether a stand-in provider's counts agree with a stand-in proxy's (#1392;
 * tools/benchmarks/memory/stand-in/agree.js): the question a job asks of the two states they
 * left. It is asked here of the states a proxy and a provider wrote, and of made-up ones for
 * everything that keeps it from being shown. No test here has a key, and no job asks it.
 */
import { spawnSync } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, afterEach, describe, expect, it } from "vitest";

import { startStandInProxy } from "../benchmarks/memory/provider-proxy.js";
import { startStandInProvider } from "../benchmarks/memory/stand-in/provider.js";
import { STATE_BYTES, agree, agreeProblems } from "../benchmarks/memory/stand-in/agree.js";

const AGREE_FILE = fileURLToPath(new URL("../benchmarks/memory/stand-in/agree.js", import.meta.url));
const CANARY = "orrery-canary-5b0e7d21c4f94a36b8d1e0f26a3c7b59";
/** A job, as the runner names one (job.js), and another run of the same workflow. */
const JOB = {
  repository: "someone/Some.Repo",
  workflow: "someone/Some.Repo/.github/workflows/memory-benchmark-agents.yml@refs/pull/7/merge",
  runId: "46654791303",
  runAttempt: "1",
  sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  ref: "refs/pull/7/merge",
  event: "pull_request",
};
const ANOTHER = { ...JOB, runAttempt: "2" };
const MESSAGES = "/v1/messages";
const COUNT = "/v1/messages/count_tokens";
const NOT_SHOWN = "it is not shown that the stand-in provider's counts agree with the proxy's";
const SAID_CALLS = "the provider did not answer as many calls as the proxy forwarded";
const SAID_CANARY = "the provider did not count as many requests with the canary as the proxy forwarded";
const SAID_WITHOUT = "the provider counted a request without the canary where a key goes";
const SAID_NO_CALL = "the provider counted a request that it did not answer as a call";
const SAID_NOTHING = "the proxy forwarded nothing";
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-agree-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

const open = [];
afterEach(async () => {
  for (const each of open.splice(0)) await each.close({ settleMs: 0 });
});

/** The two states of a job in which three calls took the proxy's way, made up, with `change` made to them. */
function states(change = () => {}) {
  const made = {
    job: structuredClone(JOB),
    proxy: {
      provider: "anthropic",
      standIn: true,
      job: structuredClone(JOB),
      ceilingMicroUsd: 1_000_000,
      stopped: null,
      closed: true,
      waiting: 0,
      neverFits: [],
      forwarded: 3,
      answered: 3,
      refused: {},
      spentMicroUsd: 20,
      reservedMicroUsd: 0,
      models: {},
    },
    provider: {
      job: structuredClone(JOB),
      closed: true,
      keys: { canary: 3, other: 0, none: 0 },
      calls: { [MESSAGES]: 2, [COUNT]: 1 },
      broken: 0,
      notFound: 0,
    },
  };
  change(made);
  return made;
}
const problems = (change) => agreeProblems(states(change));

/** One call to `to` (`{ address }` or `{ socketPath }`). Resolves to its status. */
function call(to, { path = MESSAGES, key = null } = {}) {
  return new Promise((resolve, reject) => {
    const sent = JSON.stringify({
      model: "model-plain",
      max_tokens: 10,
      messages: [{ role: "user", content: "hello" }],
    });
    const where = to.socketPath ? { socketPath: to.socketPath } : { host: "127.0.0.1", port: new URL(to.address).port };
    const outgoing = request(
      {
        ...where,
        agent: false,
        path,
        method: "POST",
        headers: {
          "content-type": "application/json",
          "content-length": Buffer.byteLength(sent),
          ...(key === null ? {} : { "x-api-key": key }),
        },
      },
      (res) => {
        res.resume();
        res.on("error", reject);
        res.on("end", () => resolve(res.statusCode));
      },
    );
    outgoing.on("error", reject);
    outgoing.end(sent);
  });
}

let jobs = 0;
/**
 * A stand-in provider and a stand-in proxy in front of it, each started in `JOB` with a state
 * file in a directory of their own, beside the job's file: `{ provider, proxy, files, end() }`.
 * `end()` closes the proxy and then the provider.
 */
async function started() {
  const dir = join(scratch, `job-${jobs++}`);
  await mkdir(dir);
  await chmod(dir, 0o700);
  const files = {
    jobFile: join(dir, "job.json"),
    proxyFile: join(dir, "proxy-anthropic.json"),
    providerFile: join(dir, "provider.json"),
  };
  await writeFile(files.jobFile, JSON.stringify(JOB));
  const provider = await startStandInProvider({ canary: CANARY, stateFile: files.providerFile, job: JOB });
  open.push(provider);
  const proxy = await startStandInProxy({
    provider: "anthropic",
    canary: CANARY,
    prices: { "model-plain": { input: 1_000_000, output: 2_000_000, maxInputTokens: 50_000, maxOutputTokens: 5_000 } },
    ceilingMicroUsd: 1_000_000,
    socketPath: join(dir, "s"),
    stateFile: files.proxyFile,
    standInHost: provider.address,
    job: JOB,
  });
  open.push(proxy);
  return {
    provider,
    proxy,
    files,
    async end() {
      expect([await proxy.close(), await provider.close()]).toEqual([true, true]);
    },
  };
}
/** The program, asked of three files: `[status, what it said]`. */
function asked({ jobFile, proxyFile, providerFile }) {
  const ran = spawnSync(
    process.execPath,
    [AGREE_FILE, "--job", jobFile, "--proxy", proxyFile, "--provider", providerFile],
    { encoding: "utf8" },
  );
  return [ran.status, `${ran.stdout}${ran.stderr}`.trim().split("\n")];
}

describe("memory benchmark: whether the stand-in provider's counts agree with the proxy's", () => {
  it("is shown of the states a stand-in proxy and a stand-in provider left, where every call took the proxy's way", async () => {
    const job = await started();
    // With a caller's own key, with none, and a count of tokens: each reaches the provider with the canary.
    expect(await call(job.proxy, { key: "a-callers-own" })).toBe(200);
    expect(await call(job.proxy)).toBe(200);
    expect(await call(job.proxy, { path: COUNT })).toBe(200);
    // It is not shown while either is running: neither state is its last.
    expect(agree(job.files)).toEqual({
      agree: false,
      lines: ["the provider's state is not its last", "the proxy's state is not its last", NOT_SHOWN],
    });
    await job.end();
    const said =
      "the two counts agree: the proxy forwarded 3 calls, and the stand-in provider answered as many, counted as many requests with the canary where a key goes, and counted no other request";
    expect(agree(job.files)).toEqual({ agree: true, lines: [said] });
    expect(asked(job.files)).toEqual([0, [said]]);
    // What it was shown from is what the two programs wrote, and nothing of the test's.
    expect(agreeProblems({ job: JOB, proxy: job.proxy.state(), provider: job.provider.state() })).toEqual([]);
  });

  it("is not shown where the provider counted something the proxy did not forward", async () => {
    // A call that went round the proxy with nothing where a key goes.
    const round = await started();
    expect(await call(round.proxy)).toBe(200);
    expect(await call(round.provider)).toBe(200);
    await round.end();
    expect(asked(round.files)).toEqual([1, [SAID_CALLS, SAID_WITHOUT, NOT_SHOWN]]);
    // One that went round it with the canary, as if something else held it.
    const held = await started();
    expect(await call(held.proxy)).toBe(200);
    expect(await call(held.provider, { key: CANARY })).toBe(200);
    await held.end();
    expect(asked(held.files)).toEqual([1, [SAID_CALLS, SAID_CANARY, NOT_SHOWN]]);
    // A request for something that is no call.
    const other = await started();
    expect(await call(other.proxy)).toBe(200);
    expect(await call(other.provider, { path: "/v1/models", key: CANARY })).toBe(404);
    await other.end();
    expect(asked(other.files)).toEqual([1, [SAID_CANARY, SAID_NO_CALL, NOT_SHOWN]]);
    // And a proxy nothing called shows nothing.
    const idle = await started();
    await idle.end();
    expect(asked(idle.files)).toEqual([1, [SAID_NOTHING, NOT_SHOWN]]);
  });

  it("asks each state for what its program writes, as the literal it writes", () => {
    expect(problems()).toEqual([]);
    // One call is a call.
    expect(
      problems(({ proxy, provider }) => {
        proxy.forwarded = 1;
        Object.assign(provider, { keys: { canary: 1, other: 0, none: 0 }, calls: { [MESSAGES]: 0, [COUNT]: 1 } });
      }),
    ).toEqual([]);

    // The provider's state: of this job, and its last.
    const notOfJob = ["the provider's state is not of this job"];
    for (const job of [ANOTHER, null, {}, { ...JOB, more: "of it" }, "a job"])
      expect([job, problems(({ provider }) => void (provider.job = job))]).toEqual([job, notOfJob]);
    for (const closed of [false, "true", 1, null])
      expect([closed, problems(({ provider }) => void (provider.closed = closed))]).toEqual([
        closed,
        ["the provider's state is not its last"],
      ]);
    // The proxy's state: a stand-in's, of the provider this stands in for, of this job, its last, never stopped.
    const notStandIn = ["the proxy is not a stand-in proxy of the provider this stands in for"];
    for (const standIn of [false, "true", 1, null, undefined])
      expect([standIn, problems(({ proxy }) => void (proxy.standIn = standIn))]).toEqual([standIn, notStandIn]);
    for (const provider of ["openai", "Anthropic", null, ["anthropic"]])
      expect([provider, problems(({ proxy }) => void (proxy.provider = provider))]).toEqual([provider, notStandIn]);
    for (const job of [ANOTHER, null, {}, "a job"])
      expect([job, problems(({ proxy }) => void (proxy.job = job))]).toEqual([
        job,
        ["the proxy's state is not of this job"],
      ]);
    for (const closed of [false, "true", 1, null])
      expect([closed, problems(({ proxy }) => void (proxy.closed = closed))]).toEqual([
        closed,
        ["the proxy's state is not its last"],
      ]);
    for (const stopped of ["an answer that could not be read", false, 0, "", undefined])
      expect([stopped, problems(({ proxy }) => void (proxy.stopped = stopped))]).toEqual([
        stopped,
        ["the proxy stopped forwarding"],
      ]);
    // Its accounting is over: no call is waiting and nothing is reserved, each said as the count `0`.
    for (const waiting of [1, "0", null, undefined, false, -1])
      expect([waiting, problems(({ proxy }) => void (proxy.waiting = waiting))]).toEqual([
        waiting,
        ["the proxy left a call waiting"],
      ]);
    for (const reserved of [1, 0.5, "0", null, undefined, false, -1])
      expect([reserved, problems(({ proxy }) => void (proxy.reservedMicroUsd = reserved))]).toEqual([
        reserved,
        ["the proxy left something reserved"],
      ]);
    // The job that asks is one: with none, neither state is of it.
    expect(problems((made) => void (made.job = null))).toEqual([
      "the provider's state is not of this job",
      "the proxy's state is not of this job",
    ]);
    // Everything that is wrong with the two states is said, and not the first thing only.
    expect(
      problems(({ proxy, provider }) => {
        Object.assign(proxy, {
          standIn: false,
          job: ANOTHER,
          closed: false,
          stopped: "a 429",
          waiting: 2,
          reservedMicroUsd: 7,
        });
        Object.assign(provider, { job: ANOTHER, closed: false });
      }),
    ).toEqual([
      "the provider's state is not of this job",
      "the provider's state is not its last",
      "the proxy is not a stand-in proxy of the provider this stands in for",
      "the proxy's state is not of this job",
      "the proxy's state is not its last",
      "the proxy stopped forwarding",
      "the proxy left a call waiting",
      "the proxy left something reserved",
    ]);
  });

  it("compares no count of a state that is not final: what is said is the state's", () => {
    // Counts that agree in nothing, in two states that are final: each of the five is said.
    const disagree = ({ proxy, provider }) => {
      proxy.forwarded = 0;
      Object.assign(provider, { keys: { canary: 1, other: 1, none: 1 }, broken: 1, notFound: 1 });
    };
    expect(problems(disagree)).toEqual([SAID_NOTHING, SAID_CALLS, SAID_CANARY, SAID_WITHOUT, SAID_NO_CALL]);
    // The same counts in a state that is not final, each way in turn: the state's one sentence, and none of a count.
    for (const [change, said] of [
      [({ provider }) => void (provider.closed = false), "the provider's state is not its last"],
      [({ provider }) => void (provider.job = ANOTHER), "the provider's state is not of this job"],
      [({ proxy }) => void (proxy.closed = false), "the proxy's state is not its last"],
      [({ proxy }) => void (proxy.job = ANOTHER), "the proxy's state is not of this job"],
      [({ proxy }) => void (proxy.stopped = "an answer that broke off"), "the proxy stopped forwarding"],
      [({ proxy }) => void (proxy.waiting = 1), "the proxy left a call waiting"],
      [({ proxy }) => void (proxy.reservedMicroUsd = 120_000), "the proxy left something reserved"],
      [({ proxy }) => void delete proxy.waiting, "the proxy left a call waiting"],
      [({ proxy }) => void delete proxy.reservedMicroUsd, "the proxy left something reserved"],
      [
        ({ proxy }) => void (proxy.standIn = false),
        "the proxy is not a stand-in proxy of the provider this stands in for",
      ],
    ]) {
      const both = (made) => {
        disagree(made);
        change(made);
      };
      expect([said, problems(both)]).toEqual([said, [said]]);
      // And with counts that agree, the state alone keeps it from being shown.
      expect([said, problems(change)]).toEqual([said, [said]]);
    }
  });

  it("compares the counts, each with the proxy's", () => {
    const [calls, canary, without, noCall] = [SAID_CALLS, SAID_CANARY, SAID_WITHOUT, SAID_NO_CALL];
    // A call the proxy forwarded that the provider did not answer, and one it answered that the proxy did not forward.
    expect(problems(({ proxy }) => void (proxy.forwarded = 4))).toEqual([calls, canary]);
    expect(problems(({ proxy }) => void (proxy.forwarded = 2))).toEqual([calls, canary]);
    // Each of the two calls is counted: neither alone is what was forwarded.
    expect(problems(({ provider }) => void (provider.calls[MESSAGES] = 3))).toEqual([calls]);
    expect(problems(({ provider }) => void (provider.calls[COUNT] = 0))).toEqual([calls]);
    expect(problems(({ provider }) => void (provider.calls = { [MESSAGES]: 3, [COUNT]: 0 }))).toEqual([]);
    expect(problems(({ provider }) => void (provider.keys.canary = 2))).toEqual([canary]);
    // A request with something else where a key goes, or with nothing, beside the right number with the canary.
    expect(problems(({ provider }) => void (provider.keys.other = 1))).toEqual([without]);
    expect(problems(({ provider }) => void (provider.keys.none = 1))).toEqual([without]);
    // A request that was broken or not found, each alone.
    expect(problems(({ provider }) => void (provider.broken = 1))).toEqual([noCall]);
    expect(problems(({ provider }) => void (provider.notFound = 1))).toEqual([noCall]);
    // A proxy that forwarded nothing shows nothing, whatever the provider counted.
    const nothing = ({ proxy, provider }) => {
      proxy.forwarded = 0;
      Object.assign(provider, { keys: { canary: 0, other: 0, none: 0 }, calls: { [MESSAGES]: 0, [COUNT]: 0 } });
    };
    expect(problems(nothing)).toEqual([SAID_NOTHING]);
    // The largest exact count is still compared, and two counts whose sum is not exact are no count of a proxy's.
    const most = Number.MAX_SAFE_INTEGER;
    const large = (messages, count) => (made) => {
      made.proxy.forwarded = most;
      Object.assign(made.provider, {
        keys: { canary: most, other: 0, none: 0 },
        calls: { [MESSAGES]: messages, [COUNT]: count },
      });
    };
    expect(problems(large(most - 1, 1))).toEqual([]);
    expect(problems(large(most, 1))).toEqual([calls]);
    expect(problems(large(most, most))).toEqual([calls]);
  });

  it("takes a state of another shape for no state, and compares nothing then", () => {
    const noProvider = ["the provider's state is not a stand-in provider's state"];
    const noProxy = ["the proxy's state is not a proxy's state"];
    for (const provider of [null, undefined, [], "a state", 7, {}])
      expect([provider, problems((made) => void (made.provider = provider))]).toEqual([provider, noProvider]);
    for (const change of [
      // A field that is missing, each in turn, and one more than a state has.
      ...["job", "closed", "keys", "calls", "broken", "notFound"].map((field) => (provider) => delete provider[field]),
      (provider) => void (provider.standIn = true),
      (provider) => void (provider[Symbol("more")] = 1),
      (provider) => void Object.defineProperty(provider, "more", { value: 1 }),
      // What it counts where a key goes: exactly the three, each a count.
      (provider) => delete provider.keys.none,
      (provider) => void (provider.keys.more = 0),
      (provider) => void (provider.keys = { "canary,other": 3, none: 0 }),
      (provider) => void (provider.keys = Object.assign(Object.create({ canary: 3 }), { other: 0, none: 0, more: 0 })),
      ...[-1, 1.5, "3", null, 2 ** 53].map((count) => (provider) => void (provider.keys.canary = count)),
      (provider) => void (provider.keys = [3, 0, 0]),
      // The calls it answers: exactly the two, each a count.
      (provider) => delete provider.calls[COUNT],
      (provider) => void (provider.calls["/v1/responses"] = 0),
      ...[-1, 1.5, "2", null, 2 ** 53].map((count) => (provider) => void (provider.calls[MESSAGES] = count)),
      (provider) => void (provider.calls = 3),
      // Broken and not found: each a count.
      ...[-1, 1.5, "0", null, false].map((count) => (provider) => void (provider.broken = count)),
      ...[-1, 1.5, "0", null, false].map((count) => (provider) => void (provider.notFound = count)),
    ])
      expect([String(change), problems(({ provider }) => void change(provider))]).toEqual([String(change), noProvider]);

    for (const proxy of [null, undefined, [], "a state", 7, {}])
      expect([proxy, problems((made) => void (made.proxy = proxy))]).toEqual([proxy, noProxy]);
    // A list is no state, whatever it was given to hold.
    expect(problems((made) => void (made.proxy = Object.assign([], made.proxy)))).toEqual(noProxy);
    for (const forwarded of [-1, 1.5, "3", null, undefined, 2 ** 53, [3]])
      expect([forwarded, problems(({ proxy }) => void (proxy.forwarded = forwarded))]).toEqual([forwarded, noProxy]);
    // Where one is no state, what is wrong with the other is still said, and no count is compared.
    expect(
      problems((made) => {
        made.provider = {};
        Object.assign(made.proxy, { closed: false, forwarded: 0 });
      }),
    ).toEqual([...noProvider, "the proxy's state is not its last"]);
    expect(
      problems((made) => {
        made.proxy = {};
        Object.assign(made.provider, { closed: false, keys: { canary: 0, other: 1, none: 0 } });
      }),
    ).toEqual(["the provider's state is not its last", ...noProxy]);
    expect(problems((made) => void Object.assign(made, { proxy: null, provider: null }))).toEqual([
      ...noProvider,
      ...noProxy,
    ]);
  });

  it("is shown nothing by a file that cannot be read, and says nothing of the file", async () => {
    let dirs = 0;
    /** Three files that show it, with `change` made to the directory they are in. */
    const filesWith = async (change = () => {}) => {
      const dir = join(scratch, `files-${dirs++}`);
      await mkdir(dir);
      const files = {
        jobFile: join(dir, "job.json"),
        proxyFile: join(dir, "proxy-anthropic.json"),
        providerFile: join(dir, "provider.json"),
      };
      const made = states();
      await writeFile(files.jobFile, JSON.stringify(made.job));
      await writeFile(files.proxyFile, JSON.stringify(made.proxy));
      await writeFile(files.providerFile, JSON.stringify(made.provider));
      await change(files, dir);
      return files;
    };
    expect(asked(await filesWith())[0]).toBe(0);

    for (const [whose, file] of [
      ["proxy", "proxyFile"],
      ["provider", "providerFile"],
    ]) {
      const cannot = (why) => [1, [`the ${whose}'s state could not be read (${why})`, NOT_SHOWN]];
      // Not there, a directory, a link to a state that would show it, more than is read, and not JSON.
      expect(asked(await filesWith((files) => rm(files[file])))).toEqual(cannot("ENOENT"));
      expect(
        asked(
          await filesWith(async (files) => {
            await rm(files[file]);
            await mkdir(files[file]);
          }),
        ),
      ).toEqual(cannot("EINVAL"));
      expect(
        asked(
          await filesWith(async (files, dir) => {
            const real = join(dir, "real.json");
            await writeFile(real, await readFile(files[file]));
            await rm(files[file]);
            await symlink(real, files[file]);
          }),
        ),
      ).toEqual(cannot("ELOOP"));
      const padded = async (files, bytes) => {
        const text = await readFile(files[file], "utf8");
        await writeFile(files[file], text + " ".repeat(bytes - Buffer.byteLength(text)));
      };
      expect(asked(await filesWith((files) => padded(files, STATE_BYTES)))[0]).toBe(0);
      expect(asked(await filesWith((files) => padded(files, STATE_BYTES + 1)))).toEqual(cannot("FAILED"));
      for (const text of ["", "{", "a secret word"])
        expect(asked(await filesWith((files) => writeFile(files[file], text)))).toEqual(cannot("it is not JSON"));
      // JSON that is no state is a state of another shape.
      for (const text of ["null", "[]", '"a state"', "7"])
        expect(asked(await filesWith((files) => writeFile(files[file], text)))[1]).toEqual([
          whose === "proxy"
            ? "the proxy's state is not a proxy's state"
            : "the provider's state is not a stand-in provider's state",
          NOT_SHOWN,
        ]);
    }
    // A job's file that holds none: the words job.js has for it. Every file that cannot be read is said.
    expect(asked(await filesWith((files) => rm(files.jobFile)))).toEqual([
      1,
      ["the job: the file could not be read as a job (ENOENT)", NOT_SHOWN],
    ]);
    expect(
      asked(await filesWith((files) => writeFile(files.jobFile, JSON.stringify({ ...JOB, sha: "main" })))),
    ).toEqual([1, ["the job: the file does not name a job: the job's sha is not one", NOT_SHOWN]]);
    expect(
      asked(
        await filesWith(async (files) => {
          for (const file of Object.values(files)) await rm(file);
        }),
      ),
    ).toEqual([
      1,
      [
        "the job: the file could not be read as a job (ENOENT)",
        "the proxy's state could not be read (ENOENT)",
        "the provider's state could not be read (ENOENT)",
        NOT_SHOWN,
      ],
    ]);
    // A job of another run: neither state is of it.
    expect(asked(await filesWith((files) => writeFile(files.jobFile, JSON.stringify(ANOTHER))))).toEqual([
      1,
      ["the provider's state is not of this job", "the proxy's state is not of this job", NOT_SHOWN],
    ]);

    // Asked another way, it ends with 2 and asks nothing.
    const files = await filesWith();
    const usage = "usage: stand-in/agree.js --job <file> --proxy <state file> --provider <state file>";
    const all = ["--job", files.jobFile, "--proxy", files.proxyFile, "--provider", files.providerFile];
    for (const args of [
      [],
      all.slice(2),
      [...all.slice(0, 2), ...all.slice(4)],
      all.slice(0, 4),
      all.slice(0, 5),
      [...all, "--more", "of it"],
      [...all, "a word"],
      ["--job", "", ...all.slice(2)],
    ]) {
      const ran = spawnSync(process.execPath, [AGREE_FILE, ...args], { encoding: "utf8" });
      expect([args, ran.status, ran.stdout, ran.stderr.trim()]).toEqual([args, 2, "", usage]);
    }
  });
});
