/** Configurations that no daemon could start with (#2603), asked of one that runs. */
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { prepare as gated } from "./work.mjs";

export const about = "config.set and config.apply of what a restart would not come back from, and what each says";
export const prepare = gated;

const team = (id, step, top = "") => `id: ${id}
name: Team
version: "1"
${top}start: s
nodes:
  s: { type: start }
  a: { type: agent, ${step} }
  e: { type: end }
edges:
  - { from: s, to: a }
  - { from: a, to: e }
`;
const HOOKED = `capabilities: { hooks: true }
hooks:
  - { id: note, event: run.finished, http: { url: "https://hooks.example.com/x" } }
`;
const AGENTS = "agents:\n  - { id: fake, command: /bin/true, roles: [builder] }\n";
const PEERS = "collaboration:\n  groups:\n    team: {}\n";
const REMOTE =
  "remotes:\n  - { id: box, destination: me@box, tailnet: { node: nABC123CNTRL, name: box.example.ts.net } }\n";

export async function run(daemon) {
  const { call, workspace } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const file = join(workspace, "orrery.config.yaml");
  const before = readFileSync(file, "utf8");
  mkdirSync(join(workspace, "starts"), { recursive: true });
  const write = (name, text) => writeFileSync(join(workspace, "starts", name), text);
  write("plain.yaml", team("plain", "agent: fake, prompt: hi"));
  write("peers.yaml", team("peers", "agent: fake, prompt: hi, collaboration: { group: team, can: [receive] }"));
  write("hooked.yaml", team("hooked", "agent: fake, prompt: hi", HOOKED));
  write("custom.yaml", team("custom", "agent: fake, prompt: hi").replace("type: agent,", "type: 'custom:nothing',"));
  write("templated.yaml", team("templated", "agent: fake, template: nowhere"));
  write("broken.yaml", "id: [\n");
  write("secret.yaml", "id: broken\nname: a-secret-word\n");
  write("broken.md", "---\nid: [\n---\nhello {{#if}}\n");

  const { result } = await call("config.get", { flatSchema: false });
  const expectedGeneration = result.generation.activeGeneration;
  const workflows = (...names) => `workflows: [${names.map((name) => `starts/${name}.yaml`).join(", ")}]\n`;
  for (const text of [
    `${AGENTS}${workflows("plain")}`,
    `agents: []\n${workflows("plain")}`,
    `${AGENTS}${workflows("peers")}`,
    `${AGENTS}${PEERS}${workflows("peers")}`,
    `${AGENTS}${PEERS}${workflows("peers")}experimental: { peer-collaboration: true }\n`,
    `${AGENTS}${workflows("peers")}experimental: { peer-collaboration: true }\n`,
    `${AGENTS}${workflows("hooked")}`,
    `${AGENTS}${workflows("hooked")}experimental: { hooks: true }\n`,
    `version: 3\nhooks: { http: { allowedUrls: ["https://hooks.example.com/*"] } }\n${AGENTS}${workflows("hooked")}experimental: { hooks: true }\n`,
    `${AGENTS}${workflows("custom")}`,
    `${AGENTS}${workflows("templated")}`,
    `${AGENTS}${workflows("broken")}`,
    `${AGENTS}${workflows("secret")}`,
    `${AGENTS}${workflows("missing")}`,
    `${AGENTS}${workflows("plain")}templates: [starts/broken.md]\n`,
    `${AGENTS}${workflows("plain")}templates: [starts/missing.md, starts/broken.md]\n`,
    `${AGENTS}${workflows("plain")}templates: ["starts/none/*.md"]\n`,
    `${AGENTS}workflows: ["\${ORRERY_RELEASE}/workflows/*.yaml"]\n`,
    `${AGENTS}${workflows("plain")}${REMOTE}`,
    `${AGENTS}${workflows("plain")}${REMOTE}experimental: { tailnet-hosts: true }\n`,
    `agents: []\n${workflows("plain", "templated")}plugins: [./plugin.mjs]\n`,
    `agents: []\n${workflows("peers")}plugins: [./plugin.mjs]\n`,
  ]) {
    writeFileSync(file, before);
    const { result: now } = await call("config.get", { flatSchema: false });
    const params = { document: "config", expectedRevision: now.config.revision, text };
    await call("config.set", { ...params, validateOnly: true });
    await call("config.set", params);
    // By hand, past what refuses it.
    writeFileSync(file, text);
    const { result: edited } = await call("config.get", { flatSchema: false });
    await call("config.apply", { expectedRevision: edited.config.revision, expectedGeneration });
  }
  writeFileSync(file, before);
}
