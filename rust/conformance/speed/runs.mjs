/** The runs that speed.mjs starts and waits for. */
/**
 * Submit `count` runs one after the other, and wait until all have succeeded or time is up. They run side by side.
 * Requests that come at the same time are refused with STORE_LOCK_TIMEOUT once one of them waits for more than
 * 100 ms. Gives a reading (reads.mjs) of the steps done. It is `failed` if the answer to a submission was lost: the
 * daemon may run it all the same, so neither is it sent again nor is this round compared.
 */
export async function submit(daemon, { count, title, workflowId, steps, patience }) {
  const ended = new Map();
  const nodes = new Map();
  const started = [];
  let [done, look, close] = [0, () => {}, () => {}];
  let lost;
  const began = performance.now();
  const until = began + patience * 1000;
  const work = (async () => {
    close = await daemon.events(({ type, runId, payload }) => {
      if (type === "step.completed" && steps.includes(nodes.get(payload.stepRunId))) done++;
      if (type === "step.scheduled") nodes.set(payload.stepRunId, payload.nodeId);
      if (!["run.completed", "run.failed", "run.cancelled"].includes(type)) return;
      ended.set(runId, type);
      look();
    }, until);
    if (!close) return false;
    for (let next = 0; next < count; next++) {
      const name = `${title} ${next}`;
      const params = { title: name, body: name, workflowId };
      const text = await daemon.call("requests.submit", params, until).catch((error) => {
        if (!error.syscall && error.code !== "ECONNRESET") throw error;
        lost = error.code;
        return undefined;
      });
      if (text === undefined) return false;
      started.push(JSON.parse(text).result.runId);
    }
    await new Promise((all) => {
      look = () => started.every((runId) => ended.has(runId)) && all();
      look();
    });
    return true;
  })();
  let timer;
  const late = new Promise((end) => (timer = setTimeout(end, patience * 1000, false)));
  const all = await Promise.race([work, late]);
  // What is still under way fails when the daemon ends.
  work.catch(() => {});
  clearTimeout(timer);
  const duration = performance.now() - began;
  close?.();
  const failed = started.find((runId) => ended.has(runId) && ended.get(runId) !== "run.completed");
  if (failed) throw new Error(`${ended.get(failed)} ${failed}`);
  const expected = count * steps.length;
  if (lost) return { status: "failed", why: `the answer to a submission was lost: ${lost}`, duration, done, expected };
  return { status: all ? "completed" : "timeout", duration, done, expected };
}
