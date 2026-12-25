/** Every method the daemon announces, asked with parameters it must refuse, and how it says so. */
export const about = "every method with parameters it must refuse";

/** Values that are the wrong type for almost any field. */
const WRONG = [null, 7, -1, 1.5, "", "x", true, [], {}, ["x"], { x: 1 }, "x".repeat(300)];
/** Fields that many methods take, so that a wrong value gets past "required". */
const FIELDS = [
  "runId",
  "planId",
  "workItemId",
  "id",
  "agentId",
  "limit",
  "status",
  "query",
  "after",
  "expectedRevision",
];

/** These would act on this computer or wait, whatever their parameters. */
const LEFT_OUT = new Set(["agents.ping", "agents.detect"]);

/** Ask each announced method that `chosen` takes with parameters that are wrong. */
export async function refuse(daemon, chosen) {
  const hello = await daemon.call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  for (const method of hello.result.methods.filter((name) => !LEFT_OUT.has(name) && chosen(name))) {
    for (const params of [undefined, null, [], "x", 7, { nothing: true }]) await daemon.call(method, params);
    for (const field of FIELDS) await daemon.call(method, { [field]: WRONG[FIELDS.indexOf(field)] });
    // All of them at once shows the order in which problems are listed.
    for (let turn = 0; turn < WRONG.length; turn += 3)
      await daemon.call(
        method,
        Object.fromEntries(FIELDS.map((field, i) => [field, WRONG[(i + turn) % WRONG.length]])),
      );
  }
}

export async function run(daemon) {
  await refuse(daemon, () => true);
  for (const method of ["runs.get", "runs.events", "runs.recovery", "runs.cancel", "runs.resume", "runs.dryRunReport"])
    await daemon.call(method, { runId: "run_none" });
  await daemon.call("artifacts.get", { artifactId: "art_none" });
  await daemon.call("plan.get", { planId: "none" });
  await daemon.call("workflows.get", { id: "none" });
  await daemon.call("inputs.answer", { inputId: "none", answer: { optionId: "approve" } });
}
