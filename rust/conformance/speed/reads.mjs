/**
 * The reads of speed.mjs. Each gives a reading, which says what became of it:
 *
 *   { status: "completed", duration, done, values }   `done` requests were answered in `duration` ms
 *   { status: "timeout", duration, done, … }          time was up with requests under way: no values. Where not one
 *                                                     was answered, `atLeast` has what each took at the least
 *   { status: "not measured", why }
 *   { status: "failed", why, … }                      it went wrong, and its numbers count for nothing (runs.mjs)
 */
const percentile = (sorted, part) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * part))];

/**
 * Ask the same again and again for `seconds`, with `atOnce` requests under way. All of it, what comes before the
 * measure too, has ended after `patience` seconds. `ask` gets the time to give up at and gives nothing if it did.
 */
export async function load(ask, { atOnce = 1, seconds, patience, usage = () => undefined }) {
  const began = performance.now();
  const until = began + patience * 1000;
  let [from, before, took, late] = [began, usage(), [], false];
  const one = async () => {
    const since = performance.now();
    if ((await ask(until)) === undefined) late = true;
    else took.push(performance.now() - since);
  };
  // The first few compile the code of one daemon and fill the caches of both. One that takes longer than the whole
  // measure is the measure: to ask again would only take longer. Many at once come after one alone has done this.
  if (atOnce === 1) {
    while (!late && performance.now() - began < 1_000) await one();
    if (!late && took.at(-1) < seconds * 1000) [from, before, took] = [performance.now(), usage(), []];
  }
  const client = async () => {
    while (!late && performance.now() - from < seconds * 1000) await one();
  };
  await Promise.all(Array.from({ length: atOnce }, client));
  const duration = performance.now() - from;
  if (late) {
    const waited = performance.now() - began;
    return {
      ...{ status: "timeout", duration: waited, done: took.length },
      ...(took.length === 0 && { atLeast: { "median ms": patience * 1000 } }),
    };
  }
  const after = usage();
  took.sort((a, b) => a - b);
  return {
    status: "completed",
    duration,
    done: took.length,
    values: {
      "requests/s": (took.length * 1000) / duration,
      "median ms": percentile(took, 0.5),
      "99% ms": percentile(took, 0.99),
      ...(before && { "processor ms/request": (after.processor - before.processor) / took.length }),
    },
  };
}

/**
 * Measure each of `reads`, alone and `atOnce`. After one that was cut short the daemon still works on requests that
 * nobody waits for, so `another` gives one for what follows. Gives the daemon that serves at the end.
 */
export async function measureReads(daemon, reads, { another, note, atOnce, ...limits }) {
  for (const { name, method, params, skip } of reads) {
    const many = `${name}, ${atOnce} at once`;
    const measured = async (what, count) => {
      const ask = (until) => daemon.call(method, params, until);
      const reading = await load(ask, { ...limits, atOnce: count, usage: daemon.usage });
      note(what, reading);
      if (reading.status === "timeout") daemon = await another();
      return reading;
    };
    const not = (what, why) => note(what, { status: "not measured", why });
    if (skip) {
      not(name, skip);
      not(many, skip);
      continue;
    }
    const alone = await measured(name, 1);
    if (alone.status === "timeout") not(many, "one alone was not answered in time");
    else if (alone.values["median ms"] * atOnce > limits.patience * 1000)
      not(many, "one after the other they would take longer than the time there is");
    else await measured(many, atOnce);
  }
  return daemon;
}
