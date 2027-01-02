/** The load of speed.mjs: agents that stream side by side, and apps that watch them and read. */
import { writeFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";
import { patiently } from "./client.mjs";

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
    /** Whether it heard the end, and each beat from the first to the last and no other. */
    has(runId) {
      const { ended, last, beats } = runs.get(runId) ?? {};
      if (ended === undefined || last === undefined || beats.size !== last + 1) return false;
      return Array.from({ length: last + 1 }, (_, beat) => beat).every((beat) => beats.has(beat));
    },
  };
}

/**
 * Start `agents` runs of the workflow "load" one after the other while `apps` apps are open, and measure for `steady`
 * seconds once all agents stream. The agents go on until each read that began in that time is answered, so that none
 * is measured under less, and then stop with a file at `stop`. Gives a reading (reads.mjs) for each figure.
 *
 * To get all to stream, to have the last reads answered, and to end, each take at most `patience` seconds. If anything
 * was not there by then, the load was not what it says it is: all that was measured under it is a `timeout`, which
 * has no ratio, also what by itself went well.
 */
export async function work(daemon, { agents, apps, steady, stop, patience }) {
  const closes = [];
  try {
    return await measured(daemon, { agents, apps, steady, stop, patience, closes });
  } finally {
    for (const close of closes) close();
  }
}

async function measured(daemon, { agents, apps, steady, stop, patience, closes }) {
  const streaming = performance.now() + patience * 1000;
  const figures = {};
  const note = (what, complete, done, expected, values) =>
    (figures[what] = { status: complete ? "completed" : "timeout", done, expected, values });
  let look = () => {};
  const open = Array.from({ length: apps }, app);
  const connected = await Promise.allSettled(
    open.map(async (one) => {
      const close = await daemon.watch(
        WATCHED,
        (method, params) => {
          one.hear(method, params);
          look();
        },
        streaming,
      );
      if (!close) throw new Error("not subscribed in time");
      closes.push(close);
    }),
  );
  if (closes.length < apps) {
    note("apps that could connect", false, closes.length, apps, { "": closes.length });
    figures["apps that could connect"].why = connected.find(({ reason }) => reason).reason.message;
    return figures;
  }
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
  for (let next = 0; next < agents; next++) {
    const since = performance.now();
    const params = { title: `Load ${next}`, body: `Load ${next}`, workflowId: "load" };
    const text = await patiently(daemon, "requests.submit", params, streaming, () => refused++);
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
  const values = (kind) => (waited[kind].length > 0 ? few(waited[kind]) : {});
  note("a submission's answer", side, waited.submission.length, agents, values("submission"));
  note("submissions refused because the store was busy", side, ids.length, agents, { "": refused });
  note("from a submission until its agent writes", side, waited.writing.length, agents, values("writing"));
  if (!side) return figures;

  // From here on all the agents stream.
  const [from, before] = [{ clock: Date.now(), ms: performance.now() }, daemon.usage()];
  const end = from.ms + steady * 1000;
  const reads = [];
  let asked = 0;
  const reading = open.map(async (_, at) => {
    await sleep((at * READ_MS) / apps);
    for (let next = at; performance.now() < end; next++) {
      const pause = sleep(Math.min(READ_MS, end - performance.now()));
      for (const [method, params] of [
        ["runs.list", { limit: 50 }],
        ["runs.get", { runId: ids[next % ids.length].runId }],
      ]) {
        const since = performance.now();
        if (since >= end) return;
        asked++;
        if ((await daemon.call(method, params, end + patience * 1000)) === undefined) return;
        reads.push(performance.now() - since);
      }
      await pause;
    }
  });
  await sleep(steady * 1000);
  const [to, after] = [Date.now(), daemon.usage()];
  await Promise.all(reading);
  writeFileSync(stop, "");
  const heard = await when(
    () => open.every((one) => ids.every(({ runId }) => one.has(runId))),
    performance.now() + patience * 1000,
  );
  const ended = Date.now();
  check();

  const whole = heard && reads.length === asked;
  const beats = open.flatMap(({ runs }) => [...runs.values()].flatMap(({ beats }) => [...beats.values()]));
  const ages = beats.filter(({ sent }) => sent >= from.clock && sent < to).map(({ age }) => age);
  note("an update's age in an app", whole, ages.length, undefined, ages.length > 0 ? usual(ages) : {});
  note("an app's read", whole, reads.length, asked, reads.length > 0 ? usual(reads) : {});
  if (before && after) {
    const used = (after.processor - before.processor) / (after.at - before.at);
    note("processors in use", whole, undefined, undefined, { "": used });
  }
  const lastBeat = Math.max(...beats.map(({ sent }) => sent));
  note("all runs ended after the last beat", whole, undefined, undefined, { s: (ended - lastBeat) / 1000 });
  return figures;
}
