/** What `judge.status` says of a judge's setup: its key, the calls it may see and who granted that, an agent as judge. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { plainRuleDisclosureQuery } from "../../../../packages/agents/dist/review-judge/index.js";
import { credentialsOf } from "./wire-auth.mjs";
import { JUDGE, env, prepare } from "./wire-secrets.mjs";

export const about = "judge.status over the ways a judge can be set up, for its owner and one who only reads";
export { env, prepare };

const agent = (id) => ({ provider: { kind: "claude-agent-sdk", agent: id, model: "claude-haiku-5-5" } });
const key = (credential) => ({ judge: { ...JUDGE, credential } });
const SETUPS = [
  ["is as it was", { judge: JUDGE }],
  ["is without its key", { judge: JUDGE }, { WIRE_JUDGE: "" }],
  [
    "may see more kinds",
    { judge: JUDGE, enabled: true, experimental: { kinds: { mcpCalls: true, edits: true, networkHosts: true } } },
  ],
  ["has a key that goes anywhere", key("judge-unpinned")],
  ["has a key that goes elsewhere", key("judge-elsewhere")],
  ["has a key in a file", key("judge-in-a-file")],
  ["has a key on another machine", key("other")],
  ["has a key there is not", key("nothing")],
  ["is an agent", { judge: agent("standin") }],
  ["is no agent there is", { judge: agent("none") }],
  ["is asked over plain http", { judge: { ...JUDGE, destination: "http://judge.invalid" } }],
  ["is asked elsewhere than was granted", { judge: { ...JUDGE, destination: "https://other.invalid/v1/messages" } }],
  ["is none", undefined],
];

export async function session({ start, workspace }) {
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  const people = {};
  const all = { workflows: "*", runs: "all" };
  const seen = [undefined, "mcp", "network"].map((kind) => plainRuleDisclosureQuery(JUDGE, kind));
  for (const [step, plainRules, more = {}] of SETUPS) {
    const review = plainRules ? `review: ${JSON.stringify({ plainRules })}` : "";
    writeFileSync(config, text.replace(/^review: .*$/m, review));
    const daemon = await start({ env: more });
    if (!people.owner) {
      const { issue } = credentialsOf(daemon, env);
      people.owner = await issue("carol", { preset: "owner", disclosures: seen });
      people.reader = await issue("reader", { permissions: ["config.read", "secrets.read"], scope: all });
    }
    for (const [name, { token }] of Object.entries(people)) {
      const { result, error } = await daemon.call("judge.status", {}, { as: token, quiet: true });
      daemon.record(`the judge ${step}, says it to the ${name}`, result ?? error);
      // Which fields there are depends on the protocol that a client says it reads.
      const protocol = { major: 2, minor: 171 };
      const { result: now, error: no } = await daemon.call("judge.status", { protocol }, { as: token, quiet: true });
      daemon.record(`the judge ${step}, says it to a newer client of the ${name}`, now ?? no);
    }
    if (step === SETUPS[0][0])
      for (const protocol of [{ major: 2, minor: 169 }, { major: 3, minor: 0 }, "2.171"])
        await daemon.call("judge.status", { protocol }, { as: people.owner.token });
    await daemon.stop();
  }
}
