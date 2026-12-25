/** Project memory (the `project-memory` flag): the notes a person keeps, and the brief an agent gets. */
import { appendFileSync } from "node:fs";
import { join } from "node:path";
import { wait } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "project memory from a first note to forgetting it, and a run that is told of it";
export const env = everyFeature;

export function prepare(workspace) {
  gated(workspace);
  // A note can be about one repository only when the workspace names it.
  appendFileSync(join(workspace, "orrery.config.yaml"), "\nmemory:\n  repo: git@github.com:Example/Demo.git\n");
}

export async function run(daemon) {
  const { until } = daemon;
  // Entries are listed by the millisecond in which they were made, and those of the same one by their random ids.
  const [call, must] = [daemon.call, daemon.must].map((ask) => async (method, params) => {
    await wait(2);
    return ask(method, params);
  });
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("memory.list", {});
  await call("memory.digest", {});
  const add = async (params) => (await must("memory.add", params)).entry.id;
  const first = await add({ kind: "convention", text: "Tabs, never spaces." });
  const second = await add({
    kind: "rationale",
    text: "Two\nlines — “quoted”.\n",
    why: "It was asked for.",
    topic: "style",
    place: "repo",
    visibility: "shareable",
  });
  await must("memory.add", { kind: "preference", text: "Short answers.", owner: "user", place: "everywhere" });
  await call("memory.add", { kind: "convention", text: "Tabs, never spaces." });
  await call("memory.add", { kind: "convention", text: "   " });
  await call("memory.add", { kind: "nothing", text: "x" });
  await call("memory.add", { kind: "lesson", text: "x", topic: "Not A Topic!" });
  await call("memory.add", { kind: "context", text: `The key is ${"sk-ant-"}${"a1B2".repeat(12)}.` });
  const third = await add({ kind: "lesson", text: "x".repeat(4000) });
  await call("memory.supersede", { id: first, kind: "convention", text: "Spaces, never tabs." });
  await call("memory.supersede", { id: first, kind: "convention", text: "Again." });
  await call("memory.supersede", { id: "none", kind: "convention", text: "Of nothing." });
  await call("memory.pin", { id: second, reason: "It matters." });
  await call("memory.pin", { id: second });
  await call("memory.unpin", { id: second });
  await call("memory.unpin", { id: second });
  for (const method of ["accept", "reject", "undo", "declinePin"]) await call(`memory.${method}`, { id: second });
  await call("memory.get", { id: second });
  await call("memory.get", { id: "none" });
  await call("memory.list", { status: ["superseded"] });
  await call("memory.list", {});
  await call("memory.digest", { since: "2026-01-01T00:00:00.000Z" });
  await call("memory.digest", { since: "2027-01-01T00:00:00.000Z", until: "2026-01-01T00:00:00.000Z" });

  const topic = { slug: "told", title: "told" };
  const { runId } = await must("runs.start", { workflowId: "compare", vars: { topic } });
  await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await call("runs.events", { runId, limit: 200 });
  await call("runs.cancel", { runId });
  await until("runs.get", { runId }, ({ run }) => run.status === "cancelled");

  await call("memory.forget", { id: third });
  await call("memory.forget", { id: third });
  await call("memory.list", {});
}
