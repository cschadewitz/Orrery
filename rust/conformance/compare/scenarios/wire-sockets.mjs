/** Who may open a WebSocket, which runs and events it is told of, and when a credential's end closes it. */
import { withWorkflows, auditOf, credentialsOf, editCredential, HELLO } from "./wire-auth.mjs";

export const about = "sockets by principal: upgrades, what a subscription is told, and a credential that ends";

export const prepare = (workspace) => withWorkflows(workspace);

export async function run(daemon) {
  const { must, until, workspace } = daemon;
  const { issue, revoke, rotate } = credentialsOf(daemon);
  const everything = { workflows: "*", runs: "all" };
  const alice = await issue("alice", { preset: "client" });
  const bob = await issue("bob", { preset: "client" });
  const reader = await issue("reader", { permissions: ["runs.read"], scope: everything });
  const agents = await issue("agents-only", { permissions: ["agents.read"], scope: everything });
  const viewer = await issue("viewer", { preset: "viewer" });
  const gone = await issue("gone", { preset: "viewer" });
  await revoke(gone.id);
  const audit = auditOf(daemon);
  const bearer = ({ token }) => ({ authorization: `Bearer ${token}` });

  for (const [step, options] of [
    ["no credential", { headers: {} }],
    ["a revoked credential", { headers: bearer(gone) }],
    ["no token at all", { headers: { authorization: "Bearer orca1.nope" } }],
    ["a revoked credential as a protocol", { headers: {}, protocols: ["orrery.v1", `orrery.bearer.${gone.token}`] }],
    ["another site's page", { headers: { authorization: `Bearer ${daemon.token}`, origin: "https://evil.example" } }],
    ["a token in the URL", { headers: {}, path: `/socket?token=${alice.token}` }],
    ["another path", { path: "/rpc" }],
  ])
    await daemon.socket(`${step} opens a socket`, options);

  // A browser cannot set a header: its token is one of the protocols it offers, which is never the answer.
  for (const protocols of [
    ["orrery.v1", `orrery.bearer.${alice.token}`],
    [`orrery.bearer.${alice.token}`, "orrery.v1"],
    ["orca.v1", `orca.bearer.${alice.token}`],
    ["orrery.v1", "orca.v1", `orrery.bearer.${alice.token}`, `orca.bearer.${alice.token}`],
    ["orrery.v1", `orrery.bearer.${gone.token}`, `orrery.bearer.${alice.token}`],
  ]) {
    const socket = await daemon.socket(`the protocols ${protocols.map((one) => one.split(".orca1.")[0]).join(", ")}`, {
      headers: {},
      protocols,
    });
    if (!socket) continue;
    await socket.request(1, "hello", HELLO);
    socket.close(1000, "done");
    await socket.wait((message) => message.closed !== undefined);
    socket.drain("and what it says to hello");
  }

  const open = async (name, credential) => {
    const socket = await daemon.socket(`${name} opens a socket`, {
      protocols: ["orrery.v1"],
      ...(credential && { headers: bearer(credential) }),
    });
    let id = 0;
    /** Ask, and record the answer with whatever was pushed before it. */
    const ask = async (method, params) => {
      const answer = await socket.request(++id, method, params);
      socket.drain(`${name}'s socket: ${method} ${JSON.stringify(params)}`);
      return answer;
    };
    return { ...socket, ask };
  };
  const sockets = {
    alice: await open("alice", alice),
    bob: await open("bob", bob),
    reader: await open("reader", reader),
    viewer: await open("viewer", viewer),
    owner: await open("owner"),
  };
  // Whether the caller may, before whether what it asked makes sense.
  await sockets.viewer.ask("runs.cancel", { runId: 1 });
  await sockets.reader.ask("runs.start", { workflowId: 7 });
  const other = await open("agents only", agents);
  for (const [method, params] of [
    ["subscribe", { runId: "none" }],
    ["subscribe", { runId: 7 }],
    ["agents.list", {}],
    ["unsubscribe", { subscriptionId: "none" }],
  ])
    await other.ask(method, params);
  await audit("sockets refused and requests refused on them");

  // One subscription to all there is, which tells each caller only of the runs it can see.
  const methods = ["run.changed", "step.changed", "event.appended", "input.opened", "input.answered"];
  for (const socket of Object.values(sockets)) await socket.ask("subscribe", { methods });
  const as = ({ token }) => ({ as: token });
  const begin = async (credential, workflowId, vars) => {
    const { runId } = await must("runs.start", { workflowId, ...(vars && { vars }) }, credential && as(credential));
    const { result } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return { runId, requestId: result.inputs[0].id };
  };
  const his = await begin(bob, "wire-gate");
  const mine = await begin(alice, "compare", { topic: { slug: "sockets", title: "alice's own" } });
  for (const { requestId } of [his, mine])
    await must("inputs.answer", { requestId, optionId: requestId === his.requestId ? "hold" : "approve" });
  const last = ({ params }, { runId }) => params?.runId === runId && params.event?.type === "run.completed";
  for (const [name, runs] of [
    ["alice", [mine]],
    ["bob", [his]],
    ["reader", [his, mine]],
    ["viewer", [his, mine]],
    ["owner", [his, mine]],
  ]) {
    for (const run of runs) await sockets[name].wait((message) => last(message, run));
    // Two runs may take turns in any order; one run's messages may not.
    const all = sockets[name].messages.splice(0);
    for (const [of, run] of Object.entries({ "alice's run": mine, "bob's run": his }))
      daemon.record(
        `what ${name} was told of ${of}`,
        all.filter(({ params }) => params?.runId === run.runId),
      );
    daemon.record(`what ${name} was told of anything else`, all.filter(({ params }) => !params?.runId).length);
  }

  // Another's run answers as one that does not exist does, and its events never come.
  const seen = await open("alice again", alice);
  for (const runId of [his.runId, "run_guessed"]) await seen.ask("subscribe", { runId, since: 0, methods });
  await seen.ask("subscribe", { runId: mine.runId, since: 0, methods: ["event.appended"] });
  await seen.ask("runs.get", { runId: his.runId });
  await seen.ask("runs.events", { runId: mine.runId, after: 3 });
  // What a run made is not told to who may only read runs, in no way there is to ask.
  const plain = await open("reader again", reader);
  await plain.ask("subscribe", { runId: mine.runId, since: 0, methods: ["event.appended"] });
  await plain.ask("runs.events", { runId: mine.runId });
  await plain.ask("runs.get", { runId: mine.runId });
  // A subscription's name is good on its own connection only.
  const { result } = await sockets.owner.ask("subscribe", { runId: mine.runId });
  for (const name of ["alice", "owner", "owner"])
    await sockets[name].ask("unsubscribe", { subscriptionId: result.subscriptionId });

  // Events of the whole store, each to who may read what changed.
  const { plans } = await must("plans.list", {});
  const { risks } = await must("risks.list", { planId: plans[0].id });
  for (const name of ["alice", "reader", "viewer", "owner"])
    await sockets[name].ask("subscribe", { methods: ["plan.changed", "config.changed", "workflows.changed"] });
  await must("risks.update", { planId: plans[0].id, key: risks[0].key, status: "mitigated" });
  for (const name of ["viewer", "owner"]) await sockets[name].wait(({ method }) => method === "plan.changed");
  const { config } = await must("config.get", { flatSchema: false });
  const patch = [{ path: "planning.planName", value: "Told to who may read the configuration" }];
  await must("config.set", { document: "config", expectedRevision: config.revision, patch });
  await sockets.owner.wait(({ method }) => method === "config.changed");
  for (const name of ["alice", "reader", "viewer", "owner"]) await sockets[name].ask("runs.list", { limit: 0 });
  await audit("runs seen and not seen");

  // A credential's end closes what it opened, before anything else is sent.
  const ends = async (name, change) => {
    const credential = await issue("alice", { preset: "client" });
    const socket = await open(name, credential);
    await socket.ask("subscribe", { runId: mine.runId });
    await change(credential, socket);
    return { credential, socket };
  };
  const closed = async (name, socket) => {
    await socket.wait((message) => message.closed !== undefined);
    socket.drain(`the socket of ${name} closes`);
  };
  const revoked = await ends("revoked", async (credential, socket) => {
    await revoke(credential.id);
    socket.send({ kind: "request", id: 99, method: "runs.list", params: {} });
  });
  await closed("the revoked", revoked.socket);
  // Nobody says a word on this one: the daemon looks by itself.
  const expired = await ends("expired", ({ id }) =>
    editCredential(workspace, id, (one) => (one.expiresAt = "2026-01-01T00:00:00Z")),
  );
  await closed("the expired", expired.socket);
  const narrowed = await ends("narrowed", ({ id }) =>
    editCredential(workspace, id, (one) => (one.permissions = ["agents.read"])),
  );
  for (const method of ["runs.list", "subscribe", "agents.list"]) await narrowed.socket.ask(method, {});
  const renewed = await rotate(alice.id);
  daemon.record("alice's new credential", renewed.token);
  await daemon.socket("alice's old credential opens a socket", { headers: bearer(alice) });
  const again = await open("alice with the new one", renewed);
  await again.ask("subscribe", { runId: mine.runId, since: 6, methods: ["event.appended"] });
  await again.ask("runs.get", { runId: his.runId });
  await closed("alice, by the old one", sockets.alice);
  await closed("alice again, by the old one too", seen);
  await audit("credentials that ended");
}
