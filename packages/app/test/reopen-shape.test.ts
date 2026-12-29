import { expect, it } from "vitest";
import { reopenProblems } from "../src/reopen-shape.js";

const project = "/home/person/project";
const kept = {
  storeDir: ".orrery",
  hosts: [{ id: "local", type: "local" }],
  workspace: { provider: "local", root: project, hostId: "local" },
  workflows: ["first-run/workflow.yaml", "workflows"],
  templates: ["templates"],
  agents: [{ id: "claude", command: "claude" }],
  humanInput: { mode: "pause" },
};
const keys = (parsed: unknown) => reopenProblems(parsed, { project }).map((problem) => problem.key);

it("accepts what setup writes, and the same configuration with defaults left out (#2596)", () => {
  expect(keys(kept)).toEqual([]);
  expect(keys({ workspace: { root: project }, workflows: ["first-run/workflow.yaml"] })).toEqual([]);
});
it.each([
  ["storeDir", { storeDir: "elsewhere" }],
  ["provider", { workspace: { provider: "worktree", repo: project } }],
  ["provider", { workspace: { ...kept.workspace, hostId: "build-box" } }],
  ["root", { workspace: { ...kept.workspace, root: "/home/person/other" } }],
  ["hosts", { hosts: [...kept.hosts, { id: "build-box", type: "ssh", host: "build-box" }] }],
  ["plugins", { plugins: ["some-plugin"] }],
  ["folders", { templates: ["../shared"] }],
  ["folders", { templates: ["C:\\shared"] }],
  ["folders", { workflows: ["first-run/workflow.yaml", "/shared"] }],
  ["sample", { workflows: ["workflows"] }],
  ["humanInput", { humanInput: { mode: "fail" } }],
  ["agents", { agents: [{ id: "claude", command: "claude", hostId: "build-box" }] }],
])("names %s as the one thing that has to stay (#2596)", (key, change) => {
  expect(keys({ ...kept, ...change })).toEqual([key]);
});
it("reports every problem at once, and does not throw on a file that is not a configuration", () => {
  expect(keys({ ...kept, plugins: ["a"], storeDir: "b" })).toEqual(["storeDir", "plugins"]);
  expect(keys(undefined)).toContain("root");
});
