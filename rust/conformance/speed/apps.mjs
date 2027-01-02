/** The load of speed.mjs: agents that stream side by side, and apps that watch them and read. */
import { writeFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";

/** What an open app hears of. */
const WATCHED = [
  ...["run.changed", "step.changed", "agent.update", "event.appended"],
  ...["input.opened", "input.answered", "input.invalidated", "agent.changed"],
];
/** An app reads the list and a run again this often. */
const READ_MS = 5_000;
/** An agent's first update comes at the end of its first beat (agent.mjs). */
const BEAT_MS = 1_000;
const ENDS = ["run.completed", "run.failed", "run.cancelled"];

const percentile = (values, part) => {
  const sorted = values.toSorted((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * part))];
};
const usual = (values) => ({ "median ms": percentile(values, 0.5), "99% ms": percentile(values, 0.99) });
const few = (values) => ({ "median ms": percentile(values, 0.5), "most ms": Math.max(...values) });

/** What one app has heard. Every app has to hear of every beat of every agent, and of the end of every run. */
function app() {
  const runs = new Map();
  const of = (runId) => runs.get(runId) ?? runs.set(runId, { beats: new Map() }).get(runId);
  return {
    runs,
    hear(method, params) {
      if (method === "agent.update") {
        for (const { title } of params.updates) {
          const [, last, beat, sent] = /^(last )?beat (\d+) at (\d+)$/.exec(title ?? "") ?? [];
          if (!sent) continue;
          const run = of(params.runId);
          run.first ??= performance.now();
          run.beats.set(Number(beat), { sent: Number(sent), age: Date.now() - Number(sent) });
          if (last) run.last = Number(beat);
        }
      } else if (method === "event.appended" && ENDS.includes(params.event.type))
        of(params.runId).ended = params.event.type;
    },
    streams: (runId) => runs.get(runId)?.first !== undefined,
    has: (runId) => {
      const run = runs.get(runId);
      return run?.ended !== undefined && run.beats.size === run.last + 1;
    },
  };
}

/**
 * Start `agents` runs of the workflow "load" one after the other while `apps` apps are open, measure for `steady`
 * seconds once all agents stream, then have them stop with a file at `stop`. Gives a reading (reads.mjs) for each
 * figure. To get all to stream, and to end, each take at most `patience` seconds. What was not there by then
 * makes the readings it would have been part of a `timeout`, which has no ratio.
 */
export async function work(daemon, { agents, apps, steady, stop, patience }) {
  const began = performance.now();
  const figures = {};
  const note = (what, status, done, expected, values) => (figures[what] = { status, done, expected, values });
  let look = () => {};
  const open = Array.from({ length: apps }, app);
  const closes = await Promise.all(
    open.map((one) =>
      daemon.watch(WATCHED, (method, params) => {
        one.hear(method, params);
        look();
      }),
    ),
  );
  /** Whether `is` holds before `until`. It is asked each time an app hears something. */
  const when = (is, until) =>
    new Promise((answer) => {
      const timer = setTimeout(() => done(false), Math.max(0, until - performance.now()));
      const done = (held) => {
        clearTimeout(timer);
        look = () => {};
        answer(held);
      };
      look = () => is() && done(true);
      look();
    });
  /** The runs that did not succeed are no slow daemon but a broken one. */
  const check = () => {
    for (const [runId, { ended }] of open[0].runs)
      if (ended && ended !== "run.completed") throw new Error(`${ended} ${runId}`);
  };

  const ids = [];
  let refused = 0;
  const waited = { submission: [], writing: [] };
  const streaming = began + patience * 1000;
  for (let next = 0; next < agents; next++) {
    const since = performance.now();
    const params = { title: `Load ${next}`, body: `Load ${next}`, workflowId: "load" };
    let text;
    for (let asked = false; !asked;)
      try {
        text = await daemon.call("requests.submit", params, streaming);
        asked = true;
      } catch (error) {
        // The store waits 100 ms for others and then refuses, with nothing done: a client asks again.
        if (error.refusal !== "STORE_LOCK_TIMEOUT") throw error;
        refused++;
      }
    if (text === undefined) break;
    waited.submission.push(performance.now() - since);
    const { runId } = JSON.parse(text).result;
    ids.push({ runId, since });
  }
  const side = ids.length === agents && (await when(() => ids.every(({ runId }) => open[0].streams(runId)), streaming));
  check();
  for (const { runId, since } of ids) {
    const { first } = open[0].runs.get(runId) ?? {};
    if (first) waited.writing.push(first - since - BEAT_MS);
  }
  const started = side ? "completed" : "timeout";
  const values = (kind) => (waited[kind].length > 0 ? few(waited[kind]) : {});
  note("a submission's answer", started, waited.submission.length, agents, values("submission"));
  note("submissions refused because the store was busy", started, ids.length, agents, { "": refused });
  note("from a submission until its agent writes", started, waited.writing.length, agents, values("writing"));
  const close = () => closes.forEach((end) => end());
  if (!side) {
    close();
    return figures;
  }

  // From here on all the agents stream.
  const [from, before] = [{ clock: Date.now(), ms: performance.now() }, daemon.usage()];
  const [end, last] = [from.ms + steady * 1000, from.ms + (steady + patience) * 1000];
  const reads = [];
  let unanswered = 0;
  const reading = open.map(async (_, at) => {
    await sleep((at * READ_MS) / apps);
    for (let next = at; performance.now() < end; next++) {
      const pause = sleep(READ_MS);
      for (const [method, params] of [
        ["runs.list", { limit: 50 }],
        ["runs.get", { runId: ids[next % ids.length].runId }],
      ]) {
        const since = performance.now();
        if ((await daemon.call(method, params, last)) === undefined) unanswered++;
        else reads.push(performance.now() - since);
      }
      await pause;
    }
  });
  await sleep(steady * 1000);
  const [to, after] = [{ clock: Date.now(), ms: performance.now() }, daemon.usage()];
  writeFileSync(stop, "");
  const all = await when(() => open.every((one) => ids.every(({ runId }) => one.has(runId))), last);
  const ended = Date.now();
  await Promise.all(reading);
  close();
  check();

  const beats = open.flatMap(({ runs }) => [...runs.values()].flatMap(({ beats }) => [...beats.values()]));
  const ages = beats.filter(({ sent }) => sent >= from.clock && sent < to.clock).map(({ age }) => age);
  const status = all ? "completed" : "timeout";
  note("an update's age in an app", status, ages.length, undefined, ages.length > 0 ? usual(ages) : {});
  const answered = unanswered === 0 ? "completed" : "timeout";
  note("an app's read", answered, reads.length, reads.length + unanswered, reads.length > 0 ? usual(reads) : {});
  if (before) {
    const used = (after.processor - before.processor) / (after.at - before.at);
    note("processors in use", "completed", 1, undefined, { "": used });
  }
  const lastBeat = Math.max(...beats.map(({ sent }) => sent));
  note("all runs ended after the last beat", status, undefined, undefined, { s: (ended - lastBeat) / 1000 });
  return figures;
}
