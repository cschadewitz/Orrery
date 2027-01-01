/** Editing the configuration while the daemon runs. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { prepare as gated } from "./work.mjs";

export const about = "config.set in all its forms, config.apply, and the comments it must keep";
export const prepare = gated;

export async function run(daemon) {
  const { call, workspace } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const file = join(workspace, "orrery.config.yaml");
  const document = "config";
  let expectedRevision;
  const read = async () => {
    const { result } = await call("config.get", { flatSchema: false });
    expectedRevision = result.config.revision;
    return result;
  };
  const shown = (step) => daemon.record(step, readFileSync(file, "utf8").split("\n"));
  await read();
  const text = readFileSync(file, "utf8");
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", { methods: ["config.changed", "workflows.changed", "agent.changed"] });

  for (const params of [
    { document, expectedRevision: "stale", text },
    { document, text: "agents: [" },
    { document, text: "agents: [", validateOnly: true },
    { document, text: text.replace("version: 1", "version: one") },
    { document, text: text.replace("version: 1", "version: one"), validateOnly: true },
    { document, text, patch: [] },
    { document },
    { document: "nothing", text },
    { document, patch: [{ path: "planning.nothing", value: 1 }] },
    { document, patch: [{ path: "agents.7.name", value: "x" }] },
    { document, patch: [{ path: "agents[0].name", value: 7 }], validateOnly: true },
    { document, edits: [{ kind: "set", path: ["__proto__"], value: 1 }] },
    { document, edits: [{ kind: "set", path: ["planning", "planName"] }] },
    { document, edits: [{ kind: "remove", path: ["nothing"] }] },
    { document, edits: [{ kind: "insert", path: ["agents"], index: 9, value: {} }] },
    { document: "permissions", edits: [{ kind: "remove", path: ["x"] }] },
  ]) {
    // One that was written moves the revision, and the next is about its own mistake.
    await call("config.set", { expectedRevision, ...params });
    await read();
  }

  // Each edit on the file the one before it left.
  const agent = { id: "second", name: "Second", type: "acp", command: "true", args: ["-x", "a: b"] };
  for (const change of [
    { patch: [{ path: "planning.planName", value: "A plan: with a colon" }] },
    { patch: [{ path: "agents[0].name", value: "é — “quotes” # not a comment" }] },
    { patch: [{ path: "agents.0.env", value: { ONE: "1", EMPTY: "", LINES: "a\nb\n", SPACE: " x " } }] },
    { patch: [{ path: "agents.0.env" }, { path: "agents.0.roles.6" }] },
    { edits: [{ kind: "insert", path: ["agents"], index: 1, value: agent }] },
    { edits: [{ kind: "move", path: ["agents"], from: 1, to: 0 }] },
    { edits: [{ kind: "set", path: ["agents", 0, "permissions"], value: { rules: [{ decision: "deny" }] } }] },
    { edits: [{ kind: "remove", path: ["agents", 0] }] },
    { edits: [{ kind: "set", path: ["agents", 0, "turnTimeoutMs"], value: 60_000 }] },
  ]) {
    await call("config.set", { document, expectedRevision, ...change });
    shown(`the file after ${JSON.stringify(change)}`);
    await read();
  }

  // Comments, order and blank lines belong to the person who wrote them.
  const own = `# Mine.\n${text
    .replace("planning:\n", "planning: # and this\n\n  # about the name\n")
    .replace("remotes: []", "remotes:   []   # none")
    .replace("  - id: local\n", '  - id: "local" # quoted\n')}\n# The end.\n`;
  writeFileSync(file, own);
  await read();
  for (const change of [
    { patch: [{ path: "planning.planName", value: "Kept" }] },
    { edits: [{ kind: "insert", path: ["agents", 0, "args"], index: 0, value: "first" }] },
    { edits: [{ kind: "remove", path: ["planning"] }] },
  ]) {
    await call("config.set", { document, expectedRevision, ...change });
    shown(`the commented file after ${JSON.stringify(change)}`);
    await read();
  }

  const { generation } = await read();
  const expectedGeneration = generation.activeGeneration;
  await call("config.apply", { expectedRevision, expectedGeneration: "none" });
  await call("config.apply", { expectedRevision: "stale", expectedGeneration });
  await call("config.apply", { expectedRevision, expectedGeneration, validateOnly: true });
  await call("config.apply", { expectedRevision, expectedGeneration });
  await call("config.apply", { expectedRevision, expectedGeneration });
  await read();
  await call("agents.list", {});
  socket.drain("what the socket saw");
  socket.close();
}
