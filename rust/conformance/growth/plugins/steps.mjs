/**
 * A plugin with steps, gates, observers and an extractor, which keeps nothing of what it is given: what grows with
 * it is the daemon, or the process that the Rust daemon runs plugins in.
 */
const completed = (data, artifactIds = []) => ({ kind: "completed", result: { artifactIds, data } });
const end = { type: "end", outcome: "success" };
const child = {
  start: "start",
  nodes: { start: { type: "start" }, note: { type: "set", vars: { word: "=vars.topic" } }, end },
  edges: [
    { from: "start", to: "note" },
    { from: "note", to: "end" },
  ],
};

/** Everything that a step can ask of the daemon, and what the daemon refuses. */
async function asks(ctx) {
  const refused = async (call) => {
    try {
      await call();
    } catch (error) {
      return error;
    }
    throw new Error("That should have been refused.");
  };
  await ctx.emit({ type: "vars.set", payload: { vars: { filler: "x".repeat(2_000) } } });
  // What costs the store nothing is asked often.
  for (let i = 0; i < 50; i++) {
    await ctx.evaluate("vars.topic + more", { more: "!" });
    await ctx.render("{{ vars.topic }} and {{ more }}", { more: "more" });
    await ctx.evalContext({ extra: ["x".repeat(2_000)] });
    await refused(() => ctx.evaluate("vars.topic *"));
  }
  await refused(() => ctx.runChild({ graph: { start: "nowhere", nodes: {}, edges: [] } }, { branch: "no" }));
  const first = await ctx.recordArtifact({ kind: "finding", name: "text" }, `${"Found. ".repeat(500)}\n`);
  const data = { json: { words: Array.from({ length: 200 }, (_, i) => `word ${i}`) }, parents: [first.id] };
  const second = await ctx.recordArtifact({ kind: "finding", name: "data" }, "", data);
  // What a plugin's own check throws goes to the daemon and back.
  const check = () => {
    throw new RangeError("not this one");
  };
  await refused(() => ctx.recordArtifact({ kind: "finding", name: "refused" }, "No.", { check }));
  await ctx.resolveInputs([{ name: "text", required: true }, { name: "none" }]);
  await ctx.stores.artifacts.content(first.id);
  await ctx.stores.events.read(ctx.run.id);
  await ctx.runChild({ graph: child, inlineId: "inline" }, { vars: { topic: "theirs" }, branch: "one" });
  await ctx.runChild({ workflow: "composed-child" }, { vars: { topic: "theirs" }, branch: "two" });
  ctx.logger.debug("asked for everything", { step: ctx.step.id });
  return completed({ filler: "y".repeat(2_000) }, [first.id, second.id]);
}

export default {
  name: "steps",
  register(api) {
    const step = (type, execute) => api.executors.register({ type, execute, validate: () => ({ warnings: [] }) });
    step("custom:asks", asks);
    step("custom:through", (ctx) => api.executors.get("set").execute({ ...ctx, node: { ...ctx.node, type: "set" } }));
    step("custom:throws", async () => {
      throw Object.assign(new TypeError("not a step"), { code: "ODD", details: { filler: "z".repeat(2_000) } });
    });
    step("custom:waits", ({ signal }) => {
      return new Promise((_, refuse) => signal.addEventListener("abort", () => refuse(signal.reason)));
    });
    api.plan.addSignalExtractor(async ({ name }) => ({ issues: name === "text" ? [] : undefined }));
    const { lifecycle } = api;
    for (const name of ["run.started", "run.finished", "step.started", "step.finished", "artifact.recorded"])
      lifecycle.on(name, () => undefined);
    for (const name of ["run.admit", "step.pre", "prompt.pre", "step.completing"])
      lifecycle.gate(name, async () => undefined, { id: name.replace(".", "-") });
  },
};
