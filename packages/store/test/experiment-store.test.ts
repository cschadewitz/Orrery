// The experiment journal (#2466): what an interrupted experiment reopens to, and who may write it.
import { spawn } from "node:child_process";
import { appendFile, copyFile, mkdir, mkdtemp, readdir, readFile, rm, truncate, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { inspect } from "node:util";
import { afterEach, describe, expect, it } from "vitest";
import { experimentRefusal, FakeClock, newId, OrreryError, reduceExperiment } from "@orrery/core";
import { EXPERIMENT_JOURNAL_DIR, JsonlExperimentJournal } from "@orrery/store";
import { childBundle } from "@orrery/testing/child-bundle";
import { created, EVALS_ON, EXPERIMENT, finished, graded, started, TRIALS } from "./fixtures/experiments.js";

const [ONE, TWO] = TRIALS;
const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
const tmp = async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-evals-"));
  dirs.push(dir);
  return dir;
};
const open = (dir: string) => new JsonlExperimentJournal(dir, { features: EVALS_ON, clock: new FakeClock() });
const file = (dir: string, id = EXPERIMENT) => join(dir, EXPERIMENT_JOURNAL_DIR, `${id}.jsonl`);
const refusal = (call: Promise<unknown>) => call.then(() => undefined, experimentRefusal);

describe("the experiment journal", () => {
  it("answers the state after each event, and a second handle reads the same", async () => {
    const dir = await tmp();
    const journal = open(dir);
    expect((await journal.append(EXPERIMENT, created)).state.trials).toHaveLength(2);
    expect((await journal.append(EXPERIMENT, started(ONE, "run_1"))).state.trials[0]).toMatchObject({ runId: "run_1" });
    await journal.append(EXPERIMENT, finished(ONE));
    await journal.append(EXPERIMENT, graded(ONE));
    const { state: last } = await journal.append(EXPERIMENT, graded(ONE, 2));
    expect(last).toMatchObject({ seq: 4, spent: [{ currency: "USD", amount: 0.25 }], trials: [{ round: 2 }, {}] });

    const again = open(dir);
    expect(await again.state(EXPERIMENT)).toEqual(last);
    // Grading again kept the first round.
    expect((await again.read(EXPERIMENT)).map((event) => event.type).slice(-2)).toEqual([
      "trial.graded",
      "trial.graded",
    ]);
    expect(await again.list()).toEqual([EXPERIMENT]);
  });

  it("refuses an event that does not apply, or is not one, and writes nothing", async () => {
    const dir = await tmp();
    const journal = open(dir);
    await journal.append(EXPERIMENT, created);
    const before = await readFile(file(dir));
    expect(await refusal(journal.append(EXPERIMENT, finished(ONE)))).toBe("trial");
    expect(await refusal(journal.append(EXPERIMENT, { ...started(ONE, "run_1"), extra: 1 } as never))).toBe("event");
    expect(await refusal(journal.append(EXPERIMENT, { ...started(ONE, "run_1"), attempt: 1n } as never))).toBe("event");
    expect(await readFile(file(dir))).toEqual(before);
  });

  it("creates nothing for a read, for an experiment that does not exist, or for an id that is a path", async () => {
    const dir = await tmp();
    const journal = open(dir);
    expect(await journal.read(EXPERIMENT)).toEqual([]);
    expect(await journal.state(EXPERIMENT)).toBeUndefined();
    expect(await journal.list()).toEqual([]);
    expect(await refusal(journal.append(EXPERIMENT, started(ONE, "run_1")))).toBe("missing");
    expect(await refusal(journal.append("../exp", created))).toBe("event");
    expect(await readdir(dir)).toEqual([]);
  });

  it("touches no disk with the flag off", async () => {
    const dir = await tmp();
    const journal = new JsonlExperimentJournal(dir, { features: { env: {} } });
    const calls = [
      journal.append(EXPERIMENT, created),
      journal.read(EXPERIMENT),
      journal.state(EXPERIMENT),
      journal.list(),
    ];
    for (const call of calls) await expect(call).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    expect(await readdir(dir)).toEqual([]);
  });
});

describe("an experiment that was interrupted", () => {
  it("reopens, cut off at any byte, to what had been acknowledged, and goes on from there", async () => {
    const dir = await tmp();
    const journal = open(dir);
    await journal.append(EXPERIMENT, created);
    await journal.append(EXPERIMENT, started(ONE, "run_1"));
    await journal.append(EXPERIMENT, finished(ONE));
    const events = await journal.read(EXPERIMENT);
    const whole = await readFile(file(dir));

    const cut = await tmp();
    await mkdir(join(cut, EXPERIMENT_JOURNAL_DIR));
    await copyFile(file(dir), file(cut));
    const reader = open(cut);
    for (let size = whole.length; size >= 0; size--) {
      await truncate(file(cut), size);
      const kept = whole.subarray(0, size).filter((byte) => byte === 0x0a).length;
      expect(await reader.state(EXPERIMENT), `${size} bytes`).toEqual(reduceExperiment(events.slice(0, kept)));
    }
    expect(await reader.list()).toEqual([]); // Created, and never acknowledged.

    // Cut inside the last event: the next append takes its place.
    await writeFile(file(cut), whole.subarray(0, -5));
    await open(cut).append(EXPERIMENT, finished(ONE));
    expect(await readFile(file(cut), "utf8")).toBe(whole.toString("utf8"));
  });

  it("takes an event again after an append failed in doubt, without a second record", async () => {
    const journal = open(await tmp());
    await journal.append(EXPERIMENT, created);
    const first = await journal.append(EXPERIMENT, started(ONE, "run_1"));
    expect(first.fresh).toBe(true);
    const replayed = { state: first.state, fresh: false };
    expect(await journal.append(EXPERIMENT, started(ONE, "run_1"))).toEqual(replayed);
    expect(await journal.append(EXPERIMENT, created)).toEqual(replayed);
    expect(await journal.read(EXPERIMENT)).toHaveLength(2);
  });

  it("gives leave to launch a trial's run once, however often its start is sent", async () => {
    const dir = await tmp();
    await open(dir).append(EXPERIMENT, created);
    // As a runner does: launch on a fresh start, else look for the run by its id.
    const launched: string[] = [];
    const run = async () => {
      const { state, fresh } = await open(dir).append(EXPERIMENT, started(ONE, "run_1"));
      if (fresh) launched.push(state.trials[0]!.runId!);
      return state.trials[0]!.runId;
    };
    expect(await Promise.all([run(), run(), run()])).toEqual(["run_1", "run_1", "run_1"]);
    await run();
    expect(launched).toEqual(["run_1"]);
  });
});

describe("several writers of one experiment", () => {
  it("records every trial of one process that appends them at the same time", async () => {
    const journal = open(await tmp());
    await journal.append(EXPERIMENT, created);
    await Promise.all(
      TRIALS.map(async (trial, i) => {
        await journal.append(EXPERIMENT, started(trial, `run_${i}`));
        await journal.append(EXPERIMENT, finished(trial));
        await journal.append(EXPERIMENT, graded(trial));
      }),
    );
    expect(await journal.state(EXPERIMENT)).toMatchObject({ seq: 6, trials: [{ round: 1 }, { round: 1 }] });
  });

  it("lets one of several processes start a trial, and keeps that start when the process is killed", async () => {
    const dir = await tmp();
    await open(dir).append(EXPERIMENT, created);
    const runs = ["run_a", "run_b", "run_c"];
    const said = await Promise.all(runs.map((run) => start(dir, run)));
    expect([...said].sort()).toEqual(["started", "trial", "trial"]);
    const state = await open(dir).state(EXPERIMENT);
    expect(state).toMatchObject({ seq: 1, trials: [{ attempt: 1, runId: runs[said.indexOf("started")] }, {}] });
  });
});

describe("a damaged journal", () => {
  const breakings: [string, (lines: string[]) => string][] = [
    ["a line that is not JSON", ([a, , c]) => `${a}\n{"v":hunter2,\n${c}\n`],
    ["an event missing", ([a, , c]) => `${a}\n${c}\n`],
    ["an event twice", ([a, b]) => `${a}\n${b}\n${b}\n`],
    ["a blank line", ([a, b]) => `${a}\n\n${b}\n`],
    ["an unknown event", ([a]) => `${a}\n{"v":1,"type":"trial.paused","seq":1}\n`],
  ];
  it.each(breakings)("is refused with its own error, unchanged: %s", async (_name, damage) => {
    const dir = await tmp();
    const journal = open(dir);
    const other = newId("exp");
    await journal.append(other, created);
    await journal.append(EXPERIMENT, created);
    await journal.append(EXPERIMENT, started(ONE, "run_1"));
    await journal.append(EXPERIMENT, finished(ONE));
    const text = damage((await readFile(file(dir), "utf8")).split("\n"));
    await writeFile(file(dir), text);

    const error: unknown = await journal.state(EXPERIMENT).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(OrreryError);
    expect(error).toMatchObject({
      code: "EXPERIMENT_INVALID",
      details: { reason: "damaged", experimentId: EXPERIMENT, problem: expect.any(String) },
    });
    // Nothing quotes the line, whose text nobody has checked.
    expect(inspect(error)).not.toContain("hunter2");
    expect(await refusal(journal.append(EXPERIMENT, started(TWO, "run_2")))).toBe("damaged");
    expect(await readFile(file(dir), "utf8")).toBe(text);

    // The other experiment goes on, and both are still listed.
    expect(await journal.append(other, started(ONE, "run_9"))).toMatchObject({ state: { seq: 1 } });
    expect(await journal.list()).toEqual([EXPERIMENT, other]);
  });

  it("is one that belongs to another experiment, and one that is not UTF-8", async () => {
    const dir = await tmp();
    const journal = open(dir);
    await journal.append(EXPERIMENT, created);
    const copy = newId("exp");
    await copyFile(file(dir), file(dir, copy));
    expect(await refusal(journal.state(copy))).toBe("damaged");
    await appendFile(file(dir), Buffer.from([0x22, 0xff, 0x22, 0x0a]));
    expect(await refusal(journal.state(EXPERIMENT))).toBe("damaged");
  });
});

const entry = fileURLToPath(new URL("./fixtures/experiment-starter.ts", import.meta.url));

/** What a process that starts the first trial, and then is killed, said of it. */
function start(dir: string, runId: string): Promise<string> {
  const bundled = childBundle(basename(entry, ".ts"), { entries: { main: entry } })?.main;
  const args = bundled ? [bundled, dir, runId] : ["--import", "tsx", entry, dir, runId];
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, args, { stdio: ["ignore", "pipe", "pipe"] });
    let said = "";
    let errors = "";
    child.stdout.on("data", (chunk: Buffer) => (said += chunk.toString()));
    child.stderr.on("data", (chunk: Buffer) => (errors += chunk.toString()));
    child.on("error", reject);
    child.on("close", () => (said ? resolve(said) : reject(new Error(errors || "the child said nothing"))));
  });
}
