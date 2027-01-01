/** What an agent's settings and its step's give a session over ACP: secrets, servers, skills, slots, hooks and typed answers. */
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { asking, line, prepareAgents, step } from "../acp-agents.mjs";

export const about = "agents with secrets, MCP servers, skills, limits, hooks and typed answers, some of them refused";
export const env = { COMPARE_KEY: "key-from-the-environment" };

const COLOR = {
  type: "object",
  properties: { color: { type: "string" }, why: { type: "string" } },
  required: ["color"],
  additionalProperties: false,
};
const server = (name, more = {}) => ({ command: "/bin/echo", args: [name], ...more });
const workflow = (id, nodes, more = {}) => ({ id: `acp-${id}`, name: id, version: "1", ...line(nodes), ...more });
const note = (more = {}) => ({
  prompt: "Write a note.",
  produces: [{ kind: "note", name: "note", path: ".orrery/acp/{{ run.id }}/note.md" }],
  ...more,
});

const WORKFLOWS = [
  workflow("typed", {
    asks: step("answers-in-the-end", {
      output: { schema: COLOR, name: "color" },
      completion: { mode: "turn-end", maxFollowUps: 3 },
    }),
  }),
  workflow("typed-in-vain", { asks: step("answers-in-the-end", { output: { schema: COLOR } }) }),
  workflow("files", {
    first: step("looks-around", note()),
    second: step("takes-files", { inputs: [{ name: "note" }] }),
    third: step("looks-around", { prompt: "Look again.", inputs: [{ name: "note" }] }),
  }),
  workflow("fewer-tools", {
    works: step("has-tools", { capabilities: { mcpServers: { disable: ["own"], enable: ["spare"] } } }),
  }),
  workflow("other-tools", {
    works: step("has-tools", { capabilities: { mcpServers: { replace: [] }, skills: { enable: ["manners"] } } }),
  }),
  workflow("manners", { works: step("takes-files", { capabilities: { skills: { enable: ["manners"] } } }) }),
  workflow("limited", { works: step("looks-around", { limits: { maxTurns: 3 } }) }),
  workflow("forks", { first: step("looks-around"), second: step("looks-around", { fork: { from: "first" } }) }),
  workflow("has-helpers", {
    works: step("looks-around", { subagents: [{ role: "critic", description: "Reads", prompt: "Read it." }] }),
  }),
  workflow("reviews", {
    works: { type: "agent", agent: { id: "looks-around" }, review: { target: "uncommitted-changes" } },
  }),
  workflow("commands", { works: { type: "agent", agent: { id: "looks-around" }, command: { run: ["true"] } } }),
];
const ALONE = [
  ...[
    "tells-its-secrets",
    "tells-an-environment-secret",
    "has-no-secret",
    "has-tools",
    "has-a-hook",
    "has-the-hook-on",
  ],
  ...["has-a-gate", "forgets", "remembers", "keeps-records"],
];

export function prepare(workspace, home) {
  const [key, manners] = [join(home, "key"), join(workspace, "manners")];
  writeFileSync(key, "secret-of-the-file\n", { mode: 0o600 });
  mkdirSync(manners);
  writeFileSync(join(manners, "SKILL.md"), "---\nname: manners\ndescription: Say please.\n---\nPlease.\n");
  const looks = { does: "looks-around" };
  prepareAgents(
    workspace,
    [
      "looks-around",
      "answers-in-the-end",
      { id: "takes-files", capabilities: { skills: { available: ["manners"] } } },
      { id: "tells-its-secrets", env: { KEY: { secret: "key" }, PLAIN: "in the open" } },
      { id: "tells-an-environment-secret", does: "tells-its-secrets", env: { KEY: { secret: "environment-key" } } },
      { id: "has-no-secret", ...looks, env: { KEY: { secret: "gone" } } },
      {
        id: "has-tools",
        ...looks,
        mcpServers: [{ name: "own", ...server("own", { env: { KEY: { secret: "key" }, A: "1" } }) }],
        capabilities: { mcpServers: { enable: ["shared"], available: ["spare"] }, skills: { available: ["manners"] } },
      },
      { id: "has-a-hook", ...looks, nativeToolHook: "experimental" },
      { id: "has-the-hook-on", ...looks, nativeToolHook: "on" },
      { id: "has-a-gate", ...looks, codexExecGate: "experimental" },
      { id: "forgets", ...looks, ownMemory: "off" },
      { id: "remembers", ...looks, ownMemory: "on" },
      { id: "keeps-records", ...looks, diagnostics: { toolCalls: "keep" } },
      { id: "takes-turns", does: "takes-its-time", maxSessions: 1 },
    ],
    WORKFLOWS,
    {
      secrets: {
        key: { host: "local", provider: "file", path: key },
        "environment-key": { host: "local", provider: "env", name: "COMPARE_KEY" },
        gone: { host: "local", provider: "file", path: join(home, "no-such-key") },
      },
      capabilities: {
        mcpServers: { shared: server("shared"), spare: server("spare", { env: { B: "2" } }) },
        skills: { manners: { path: manners, version: "3" } },
      },
      limits: { agentSlotWaitMs: 20_000 },
    },
  );
}

export async function run(daemon) {
  const { begin, story, talking } = asking(() => daemon);
  await daemon.call("agents.list");
  for (const id of ALONE) await story(await begin(id), { log: !id.startsWith("tells") });
  for (const { id } of WORKFLOWS) {
    const runId = await begin(id.slice("acp-".length), { must: false });
    if (!runId) continue;
    await story(runId);
    await daemon.call("artifacts.list", { runId });
  }

  // The second waits until the first is done with the one session that the agent may have.
  const first = await begin("takes-turns");
  await talking(first, "takes-turns");
  const second = await begin("takes-turns", { again: true });
  await story(first);
  await story(second);
  await daemon.call("agents.list");
}
