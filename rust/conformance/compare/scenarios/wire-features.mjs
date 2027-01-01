/**
 * What the flagged features add: their methods for who holds their rights, for who holds one by a name this build does
 * not know, and for nobody, on a daemon with the flags on, off, one that only reads and one that knows no callers.
 * The same methods by HTTP and by a socket.
 */
import { existsSync } from "node:fs";
import { join } from "node:path";
import { UI_EXAMPLE_SPEC } from "../../../../packages/protocol/dist/agent-ui-example.js";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf, editCredential } from "./wire-auth.mjs";

export const about = "what the flagged features offer, by flag, by right, by how the daemon was started, and by socket";

const NEVER = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";
/** One method or more of each feature that has a right of its own. */
const ASKS = [
  ["ui.catalog", {}],
  ["ui.views.list", {}],
  ["ui.views.save", { spec: UI_EXAMPLE_SPEC }],
  ["ui.feedback.list", { viewId: NEVER }],
  ["ui.data.query", { viewId: NEVER, revision: 1 }],
  ["dashboard.session", {}],
  ["dashboard.signin.pending", {}],
  ["dashboard.watch", {}],
  ["coordinator.threads.list", {}],
  ["memory.list", {}],
  ["triggers.list", {}],
  ["devices.list", {}],
  ["hooks.deliveries.list", {}],
  ["secrets.list", {}],
];

export async function session({ start, workspace, record }) {
  // Rights given out for features that this daemon does not have.
  let daemon = await start();
  const given = credentialsOf(daemon, everyFeature);
  const narrow = { workflows: ["none"], runs: "owned" };
  const people = {
    owner: await given.issue("owner", { preset: "owner" }),
    designer: await given.issue("designer", { permissions: ["ui.read"], scope: narrow }),
    older: await given.issue("older", { permissions: ["runs.read", "ui.read"], scope: narrow }),
    "by hand": await given.issue("by-hand", { permissions: ["runs.read"], scope: narrow }),
    plain: await credentialsOf(daemon).issue("plain", { preset: "owner" }),
  };
  // What a build with other names for its rights wrote, and a right in the wrong place: neither says anything.
  editCredential(workspace, people.older.id, (one) => (one.uiPermissions = ["ui.read", "ui.write", "ui.everything"]));
  editCredential(workspace, people["by hand"].id, (one) => one.permissions.push("ui.read", "coordinator.use"));
  const as = (name, method, params = {}, more = {}) =>
    daemon.call(method, params, { as: people[name]?.token ?? null, ...more });
  const offered = async (step, names = Object.keys(people)) => {
    for (const name of names) {
      const { result, error } = await as(name, "hello", HELLO, { quiet: true });
      record(`what ${name} is offered ${step}`, result?.methods ?? error);
    }
  };
  const kept = (step) =>
    record(
      `the directories ${step}`,
      ["coordinator", "ui-views", "memory", "dashboard"].map((name) => [
        name,
        existsSync(join(workspace, ".orrery", name)),
      ]),
    );
  const NOTICES = ["ui.changed", "dashboard.signin.changed", "memory.changed", "peers.changed"];

  await offered("without the features");
  for (const name of ["owner", "designer"]) for (const [method, params] of ASKS) await as(name, method, params);
  const headers = { authorization: `Bearer ${people.owner.token}` };
  let socket = await daemon.socket("a socket without the features", { headers });
  await socket.request(1, "subscribe", { methods: NOTICES });
  for (const [at, [method, params]] of ASKS.entries()) await socket.request(`ask ${at}`, method, params);
  socket.drain("what it answers");
  socket.close();
  kept("without the features");
  await daemon.stop();

  // The same credentials where the features are there.
  daemon = await start({ env: everyFeature });
  const audit = auditOf(daemon);
  await offered("with the features");
  kept("before the first of anything");
  for (const name of Object.keys(people)) for (const [method, params] of ASKS) await as(name, method, params);
  kept("after the first of anything");
  await audit("rights by name");

  // A view from its first draft to its end over one socket.
  socket = await daemon.socket("a socket with the features", { headers });
  let asks = 0;
  const ask = async (method, params = {}) => {
    const answer = await socket.request(`by socket ${++asks}`, method, params);
    record(`by socket: ${method}`, answer?.result ?? answer?.error);
    return answer?.result;
  };
  await ask("ui.catalog");
  await ask("ui.views.validate", { spec: UI_EXAMPLE_SPEC });
  const viewId = (await ask("ui.views.save", { spec: { ...UI_EXAMPLE_SPEC, title: "By socket" } }))?.view.id ?? NEVER;
  await ask("ui.views.save", { viewId, expectedRevision: 1, spec: UI_EXAMPLE_SPEC });
  await ask("ui.views.save", { viewId, expectedRevision: 1, spec: UI_EXAMPLE_SPEC });
  await ask("ui.views.get", { viewId });
  await ask("ui.views.activate", { viewId, revision: 2 });
  await ask("ui.views.pin", { viewId });
  await ask("ui.views.rename", { viewId, title: "Renamed by socket" });
  await ask("ui.feedback.add", { viewId, revision: 2, text: "Larger, please." });
  await ask("ui.feedback.list", { viewId });
  await ask("ui.views.list");
  const { bindings } = (await ask("ui.data.query", { viewId, revision: 2 })) ?? {};
  record(
    "the states of its parts",
    Object.values(bindings ?? {}).map(({ state }) => state),
  );
  await ask("ui.views.delete", { viewId });
  await ask("ui.views.list");
  await ask("dashboard.session");
  await ask("coordinator.threads.list");
  await ask("memory.list");
  socket.close();
  await audit("a view by socket");

  // A page that comes back with what it knew learns that this is another daemon on the same store.
  const overview = async (step, params) => {
    const { result, error } = await as("owner", "dashboard.overview", params, { quiet: true });
    record(`the overview ${step}`, error ?? { unchanged: result.data.unchanged ?? false, daemon: result.data.daemon });
    return result;
  };
  const before = await overview("at first", {});
  await daemon.stop();
  daemon = await start({ env: everyFeature });
  const after = await overview("after a restart, by what was known before", { since: before?.revision });
  record("another daemon on the same store", {
    revision: after?.revision !== before?.revision,
    instance: after?.context?.instanceId !== before?.context?.instanceId,
    workspace: after?.context?.workspaceId === before?.context?.workspaceId,
  });
  await daemon.stop();

  for (const [step, args] of [
    ["that only reads", ["--read-only"]],
    ["that knows nobody", ["--unauthenticated-loopback"]],
  ]) {
    daemon = await start({ env: everyFeature, args });
    await offered(`by a daemon ${step}`, ["owner", "anybody"]);
    for (const [method, params] of ASKS) await as(step.endsWith("nobody") ? "anybody" : "owner", method, params);
    if (step.endsWith("reads")) await overview(`of a daemon ${step}`, {});
    await daemon.stop();
  }
}
