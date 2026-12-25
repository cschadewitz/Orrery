/** What an agent is given before its first turn: a model, tools and skills. */
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { begin, hello, hire, line, stage, story } from "./runs-nodes.mjs";

export const about = "models an agent offers or not, one session for a whole run, skills and MCP servers";

const step = (agent, kind, more) => ({
  type: "agent",
  agent,
  prompt: `Write ${kind}.`,
  produces: [{ kind, path: `.orrery/agents/${kind}.md` }],
  completion: { maxFollowUps: 0 },
  ...more,
});
const one = (id, agent, more) => line(id, { write: step(agent, id, more), done: { type: "end" } });
const skill = (id) => ({ capabilities: { skills: { enable: [id] } } });

const WORKFLOWS = [
  // One session for both steps. The agent leaves the model it was given in the first.
  line("kept", { one: step("apt", "first"), two: step("apt", "second"), done: { type: "end" } }),
  one("unoffered", "wanting"),
  one("unasked", "plain"),
  one("skilled", "reader", {
    capabilities: { skills: { enable: ["careful"] }, mcpServers: { enable: ["tools"] } },
  }),
  one("unskilled", "plain", skill("careful")),
  one("changed", "reader", skill("changed")),
  one("lost", "reader", skill("lost")),
];

/** Of the skill `changed` as it is when the daemon starts, which would not start with another one. */
const DIGEST = "sha256:6e02d42520bf0c566f5e53230749ef323b5ae3babac7651ccec3ed705539d899";

const model = (value) => ({ id: value, name: `Model ${value}` });
const OFFERED = {
  id: "model",
  name: "Model",
  category: "model",
  type: "select",
  currentValue: "small",
  options: ["small", "large"].map((value) => ({ value, name: `Model ${value}` })),
};

export function prepare(workspace) {
  const skills = join(workspace, "skills");
  for (const id of ["careful", "changed", "lost"]) {
    mkdirSync(join(skills, id), { recursive: true });
    writeFileSync(join(skills, id, "SKILL.md"), `# ${id}\n\nLook twice.\n`);
  }
  stage(workspace, {
    workflows: WORKFLOWS,
    playbook: {
      kinds: {
        first: [{ setConfig: { configId: "model", value: "small" }, body: "With another model." }],
        skilled: [{ body: "The prompt was:\n\n{prompt}\n" }],
      },
    },
    edit(config) {
      config.capabilities = {
        skills: {
          careful: { path: join(skills, "careful"), version: "3", description: "For careful work." },
          changed: { path: join(skills, "changed"), digest: DIGEST },
          lost: { path: join(skills, "lost") },
        },
        mcpServers: { tools: { command: "/bin/true", args: ["--quiet"], env: { WORD: "a word" } } },
      };
      const env = { ORRERY_CONFIG_OPTIONS_JSON: JSON.stringify([OFFERED]) };
      const models = ["small", "large"].map(model);
      hire(config, "apt", { env, models, defaultModel: "large", sessionMode: "per-run" });
      hire(config, "wanting", { env, models: [model("huge")], defaultModel: "huge" });
      const capabilities = {
        skills: { available: ["careful", "changed", "lost"] },
        mcpServers: { available: ["tools"] },
      };
      hire(config, "plain", { models: [model("only")], defaultModel: "only", capabilities });
      hire(config, "reader", {
        env: { ORRERY_EMBEDDED_CONTEXT: "1", ORRERY_SESSION_LOG: join(workspace, ".orrery-demo", "sessions.jsonl") },
        capabilities,
      });
    },
  });
}

export async function run(daemon) {
  await hello(daemon);
  const skills = join(daemon.workspace, "skills");
  writeFileSync(join(skills, "changed", "SKILL.md"), "Look away.\n");
  rmSync(join(skills, "lost"), { recursive: true });
  for (const { id } of WORKFLOWS) {
    const runId = await begin(daemon, id);
    if (runId) await story(daemon, runId, { artifacts: true });
  }
}
