/** Hours of steady work on one daemon, for long.mjs. */
import { setTimeout as sleep } from "node:timers/promises";
import { slope } from "../growth/readings.mjs";
import { patiently } from "./client.mjs";
import { verdictOf } from "./long-report.mjs";

const WATCHED = ["run.changed", "step.changed", "agent.update", "event.appended", "agent.changed"];
const ENDS = ["run.completed", "run.failed", "run.cancelled"];
const READ_MS = 5_000;

/** What works on one daemon minute after minute. A minute, all it waits for included, ends `patience` seconds late at most. */
function working(daemon, { apps, patience, minuteMs }) {
  const ends = new Map();
  const open = [];
  const limit = () => performance.now() + patience * 1000;
  const connect = async (at, until) => {
    const heard = (method, { runId, event }) =>
      method === "run.changed" && ENDS.includes(event) && ends.set(runId, event);
    open[at] = await daemon.watch(WATCHED, heard, until);
    if (!open[at]) throw new Error(`an app was not subscribed in ${patience} s`);
  };
  return {
    async come() {
      const until = limit();
      for (let at = 0; at < apps; at++) await connect(at, until);
    },
    leave: () => open.splice(0).forEach((close) => close?.()),
    async minute(round) {
      const end = performance.now() + minuteMs;
      const until = end + patience * 1000;
      const ask = async (method, params) => {
        const text = await patiently(daemon, method, params, until);
        if (text === undefined) throw new Error(`${method} had no answer ${patience} s after the minute was over`);
        return text;
      };
      const params = { title: `Minute ${round}`, body: "Work.", workflowId: "load" };
      const { runId } = JSON.parse(await ask("requests.submit", params)).result;
      open[round % apps]?.({ cut: round % 2 === 1 });
      await connect(round % apps, until);
      while (performance.now() < end) {
        const next = sleep(Math.min(READ_MS, Math.max(0, end - performance.now())));
        await ask("runs.list", { limit: 50 });
        await ask("runs.get", { runId });
        await next;
      }
      for (; !ends.has(runId); await sleep(100))
        if (performance.now() > until) throw new Error(`${runId} did not end ${patience} s after the minute was over`);
      if (ends.get(runId) !== "run.completed") throw new Error(`${ends.get(runId)} ${runId}`);
      ends.clear();
    },
  };
}

/**
 * Work for `minutes`, with a reading by `rest` after every `every` of them, the last at the very end. Then have a new
 * daemon work on the same store until its first reading. Gives `{ status, readings, … }`: only a `completed` one has a `verdict` on what was kept.
 * Of one that is `incomplete`, `why` says what went wrong. `serve` starts a daemon, `save` gets the result so far.
 */
export async function longRun({ serve, rest, save, minutes, every, apps, patience, minuteMs = 60_000 }) {
  const result = { status: "incomplete", why: "it has not ended", readings: [] };
  /** Do `work` with a daemon, which has to start and to stop by itself. */
  const withDaemon = async (work) => {
    const daemon = await serve();
    const on = working(daemon, { apps, patience, minuteMs });
    let stopped = false;
    try {
      await on.come();
      await work(daemon, on);
      on.leave();
      stopped = true;
      if ((await daemon.stop()).forced) throw new Error("it did not stop when it was told to");
    } finally {
      on.leave();
      if (!stopped) await daemon.kill();
    }
  };
  let stage = "the first daemon";
  try {
    await withDaemon(async (daemon, on) => {
      for (let minute = 1; minute <= minutes; minute++) {
        stage = `minute ${minute}`;
        await on.minute(minute);
        if (minute % every) continue;
        on.leave();
        result.readings.push(await rest(daemon, minute));
        save(result);
        if (minute < minutes) await on.come();
      }
      stage = "the end";
    });
    stage = "the new daemon on the same store";
    let again;
    await withDaemon(async (daemon, on) => {
      for (let minute = 1; minute <= every; minute++) await on.minute(minute);
      on.leave();
      again = await rest(daemon, every);
    });
    const { readings } = result;
    const perHour = slope(
      readings.map(({ minute }) => minute / 60),
      readings.map(({ memory }) => memory / 1_048_576),
    );
    return { status: "completed", readings, again, perHour, verdict: verdictOf({ readings, again, minutes }) };
  } catch (error) {
    return { ...result, why: `${stage}: ${error.message}` };
  }
}
