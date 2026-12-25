/** Views that agents design (the `agent-ui` flag): checking, saving, reading, commenting and their data. */
import { readdirSync, readFileSync } from "node:fs";
import { UI_EXAMPLE_SPEC } from "../../../../packages/protocol/dist/agent-ui-example.js";
import { everyFeature } from "../features.mjs";

export const about = "agent-designed views from a checked spec to their data";
export const env = everyFeature;

const FIXTURES = new URL("../../../../packages/protocol/fixtures/agent-ui-v1/", import.meta.url);
const fixtures = (kind) =>
  readdirSync(new URL(`${kind}/`, FIXTURES))
    .filter((name) => name.endsWith(".json"))
    .sort()
    .map((name) => [`${kind}/${name}`, JSON.parse(readFileSync(new URL(`${kind}/${name}`, FIXTURES), "utf8"))]);

export async function run(daemon) {
  const { call, must } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("ui.catalog", {});
  const valid = fixtures("valid");
  for (const [name, spec] of [...valid, ...fixtures("invalid"), ...fixtures("limits")]) {
    daemon.record("the next spec", name);
    await call("ui.views.validate", { spec });
  }
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", {});

  const { view } = await must("ui.views.save", { spec: UI_EXAMPLE_SPEC, note: "The first one." });
  const viewId = view.id;
  for (const [, spec] of valid) await call("ui.views.save", { spec });
  await call("ui.views.save", { spec: { nothing: true } });
  await call("ui.views.list", {});
  await call("ui.views.save", { viewId, spec: UI_EXAMPLE_SPEC });
  await call("ui.views.save", { viewId, expectedRevision: 7, spec: UI_EXAMPLE_SPEC });
  await must("ui.views.save", { viewId, expectedRevision: 1, spec: { ...UI_EXAMPLE_SPEC, title: "Second" } });
  await call("ui.views.get", { viewId });
  await call("ui.views.get", { viewId, revision: 1 });
  await call("ui.views.get", { viewId, revision: 9 });
  await call("ui.views.activate", { viewId, revision: 2 });
  await call("ui.views.activate", { viewId, revision: 9 });
  await call("ui.views.pin", { viewId });
  await call("ui.views.list", { pinned: true });
  await call("ui.views.unpin", { viewId });
  await call("ui.views.rename", { viewId, title: "Renamed — “twice”" });
  await call("ui.data.query", { viewId, revision: 2 });
  await call("ui.data.query", { viewId, revision: 2, bindings: ["agents", "nothing"] });

  const { feedback } = await must("ui.feedback.add", { viewId, revision: 2, nodeId: "root", text: "Wider, please." });
  await call("ui.feedback.add", { viewId, revision: 2, nodeId: "nowhere", text: "Where?" });
  await call("ui.feedback.add", { viewId, revision: 2, text: "   " });
  await call("ui.feedback.list", { viewId });
  const feedbackId = feedback.id;
  const third = { viewId, expectedRevision: 2, spec: UI_EXAMPLE_SPEC, addresses: [feedbackId] };
  await must("ui.views.save", third);
  await call("ui.feedback.resolve", { viewId, feedbackId });
  await call("ui.feedback.resolve", { viewId, feedbackId });
  await call("ui.feedback.list", { viewId, open: true });
  await call("ui.views.list", { status: "draft" });
  await call("ui.views.delete", { viewId });
  await call("ui.views.get", { viewId });
  socket.drain("what the socket saw");
  socket.close();
}
