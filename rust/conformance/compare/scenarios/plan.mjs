/** What a person does to a plan: decide, reopen, waive, update a risk, release a claim. */
export const about = "decisions, dependencies, risks and claims of the demo's plan, changed by hand";

export async function run(daemon) {
  const { call, must } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const [{ id: planId }] = (await must("plans.list", {})).plans;
  const socket = await daemon.socket("a socket", {});
  if (socket) await socket.request(1, "subscribe", { events: true, plans: [planId] });

  /** The plan as it now stands, and what the socket heard of the change. */
  const show = async (step) => {
    await call("plan.get", { planId });
    await call("items.list", { planId });
    for (const list of ["dependencies.list", "risks.list", "decisions.list"]) await call(list, { planId });
    if (!socket) return;
    // Changes close together are told as one, so what counts is all of what was told by the end.
    await new Promise((quiet) => setTimeout(quiet, 400));
    const heard = socket.messages.splice(0).map(({ params }) => params);
    const kinds = [...new Set(heard.flatMap((told) => told?.kinds ?? []))].sort();
    daemon.record(`what the socket heard: ${step}`, { kinds, last: heard.at(-1)?.seq ?? null });
  };
  const { decisions } = await must("decisions.list", { planId });
  const { dependencies } = await must("dependencies.list", { planId });
  const { risks } = await must("risks.list", { planId });
  await show("nothing yet");

  const [decision] = decisions;
  const choices = [...decision.options.map(({ key }) => key), "none"];
  for (const params of [
    { planId: "none", key: decision.key, option: choices[0] },
    { planId, key: "none", option: choices[0] },
    ...choices.map((option) => ({ planId, key: decision.key, option })),
  ])
    await call("decisions.decide", params);
  await show("decided over again");
  await call("decisions.reopen", { planId, key: "none" });
  await call("decisions.reopen", { planId, key: decision.key });
  await call("decisions.reopen", { planId, key: decision.id });
  await show("reopened");
  // Against what the matrix would choose, with the reason, by the decision's id.
  await call("decisions.decide", {
    planId,
    key: decision.id,
    option: choices.at(-2),
    rationale: "I know “why”.\nTwo lines.",
  });
  await call("decisions.decide", { planId, key: decision.key, option: choices.at(-2) });
  await show("decided");

  await call("dependencies.waive", { planId, dependencyId: "none" });
  await call("dependencies.waive", { planId: "none", dependencyId: dependencies[0].id });
  for (const { id: dependencyId } of dependencies) await call("dependencies.waive", { planId, dependencyId });
  await call("decisions.reopen", { planId, key: decision.key });
  for (const { id: dependencyId } of dependencies)
    await call("dependencies.waive", { planId, dependencyId, rationale: "Not needed." });
  await show("waived");

  await call("risks.update", { planId, key: "none", status: "closed" });
  for (const status of ["mitigating", "mitigated", "accepted", "realized", "closed", "open", "perhaps"])
    await call("risks.update", { planId, key: risks[0].key, status });
  await call("risks.update", { planId, key: risks.at(-1).id, status: "accepted" });
  await show("risks");

  const { claims } = await must("claims.list", {});
  await call("claims.release", { workItemId: "none" });
  for (const { workItemId } of claims) {
    await call("claims.release", { workItemId });
    await call("claims.release", { workItemId, force: true });
  }
  await call("claims.list", {});
  await show("claims");
  socket?.close();
}
