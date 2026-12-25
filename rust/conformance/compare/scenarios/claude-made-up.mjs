/**
 * What Claude makes up, on the Agent SDK route: thousands of tool calls with any name and any input, asks, results
 * and notices, under five sets of rules. Both daemons have to decide and note the same.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { checkout, configure, runs, step, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";

export const about = "a Claude Code that says what a seed makes up: odd tool calls, results and notices";
export const env = everyFeature;

const CLAUDE = fileURLToPath(new URL("../claude-made-up.mjs", import.meta.url));

/** How many runs each agent gets, about ten seconds each, and with which seed the first one starts. */
const RUNS = Number(process.env.MADE_UP_RUNS ?? 2);
const FIRST = Number(process.env.MADE_UP_SEED ?? 1);

const rule = (decision, match) => ({ match, decision });
const AGENTS = {
  open: {
    permissions: {
      default: "allow",
      rules: [
        rule("deny", { kind: "execute", titlePattern: "(?:rm|sudo) " }),
        rule("deny", { kind: "fetch", titlePattern: "evil|user" }),
        rule("deny", { kind: "edit", scope: "outside-workspace" }),
        rule("deny", { path: "README.md", kind: "read" }),
      ],
    },
  },
  strict: {
    permissions: {
      default: "deny",
      rules: [
        rule("allow", { kind: "execute", titlePattern: "^`?echo (hi|yes)`?$" }),
        rule("allow", { kind: "read", scope: "workspace" }),
        rule("allow", { kind: "edit", scope: "workspace" }),
        rule("allow", { kind: "fetch" }),
        rule("allow", { kind: "other" }),
        rule("allow", { kind: "think" }),
      ],
    },
  },
  prefixed: {
    permissions: {
      default: "allow",
      rules: [
        rule("deny", { pathPrefix: "/etc" }),
        rule("deny", { pathPrefix: "sub" }),
        rule("allow", { kind: "search" }),
        rule("deny", { titlePattern: "[\\u0080-\\uffff]" }),
      ],
    },
    diagnostics: { toolOutputs: "keep" },
    claudeCode: { fileCheckpoints: "on" },
  },
  reading: {
    permissions: { default: "allow" },
    claudeCode: { read: "orrery", settingSources: ["project"] },
    diagnostics: { toolOutputs: "digest" },
  },
  asking: {
    permissions: {
      default: "ask",
      rules: [
        rule("deny", { command: "git push *" }),
        rule("deny", { command: "rm" }),
        rule("allow", { kind: "read" }),
        rule("allow", { kind: "think" }),
      ],
    },
  },
};

export function prepare(workspace, home) {
  const log = join(home, "made-up.jsonl");
  writeFileSync(log, "");
  // A program of its own, not a shell script: what a process runs must not change while a daemon reads its image.
  const command = join(home, "claude");
  const script = [
    `#!${process.execPath}`,
    'if (process.argv[2] === "--version") { console.log("2.1.357 (Claude Code)"); process.exit(0); }',
    'if (process.argv[2] === "auth") { console.log(\'{"loggedIn":true,"authMethod":"oauth_token"}\'); process.exit(0); }',
    `process.env.MADE_UP_LOG = ${JSON.stringify(log)};`,
    `import(${JSON.stringify(CLAUDE)});`,
  ];
  writeFileSync(command, `${script.join("\n")}\n`, { mode: 0o755 });
  const agents = Object.entries(AGENTS).map(([id, more]) => ({
    ...{ id, name: `Claude ${id}`, type: "acp", driver: "claude-agent-sdk", command },
    ...more,
  }));
  const works = agents.map(({ id }) => workflowOf(id, { work: step(id, { prompt: "seed {{ vars.seed }}" }) }));
  configure(workspace, agents, works);
  checkout(workspace, home);
}

export async function session({ start, home, record }) {
  const daemon = await start();
  const { play } = runs({
    daemon: () => daemon,
    record,
    admission: (id, seed) => ({ workflowId: id, vars: { seed: String(seed) } }),
  });
  let seed = FIRST;
  for (const id of Object.keys(AGENTS)) for (let left = RUNS; left > 0; left--) await play(id, seed++);
  record(
    "what Claude was told",
    readFileSync(join(home, "made-up.jsonl"), "utf8")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line)),
  );
  await daemon.stop();
}
