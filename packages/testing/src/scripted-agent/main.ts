#!/usr/bin/env node
/**
 * Entry point: `orrery-scripted-agent --playbook pb.yaml [--state s.json] [--log prompts.jsonl]`
 * Speaks ACP over stdio. Also honours ORRERY_PLAYBOOK / ORRERY_PLAYBOOK_JSON env vars, and
 * ORRERY_CONFIG_OPTIONS_JSON (the playbook's `configOptions`, set by `scriptedAgentSpec`), and
 * ORRERY_MCP_OVER_ACP=1 (advertise MCP over ACP whatever the playbook says).
 */
import { readFile } from "node:fs/promises";
import { parseArgs } from "node:util";
import * as acp from "@agentclientprotocol/sdk/unstable";
import { stdioAcpStream } from "@orrery/agents";
import { parse as parseYaml } from "yaml";
import { ScriptedAgent } from "./agent.js";
import { parsePlaybook } from "./playbook.js";

async function main(): Promise<void> {
  const { values } = parseArgs({
    options: {
      playbook: { type: "string" },
      state: { type: "string" },
      log: { type: "string" },
      name: { type: "string" },
    },
  });
  let raw: unknown = {};
  const file = values.playbook ?? process.env.ORRERY_PLAYBOOK;
  if (process.env.ORRERY_PLAYBOOK_JSON) raw = JSON.parse(process.env.ORRERY_PLAYBOOK_JSON);
  else if (file) raw = parseYaml(await readFile(file, "utf8"));
  if (process.env.ORRERY_CONFIG_OPTIONS_JSON) {
    raw = { ...(raw ?? {}), configOptions: JSON.parse(process.env.ORRERY_CONFIG_OPTIONS_JSON) as unknown };
  }
  const agent = new ScriptedAgent({
    playbook: parsePlaybook(raw),
    ...(values.state ? { stateFile: values.state } : {}),
    ...(values.log ? { promptLog: values.log } : {}),
    ...(values.name ? { name: values.name } : {}),
    ...(process.env.ORRERY_SESSION_LOG ? { sessionLog: process.env.ORRERY_SESSION_LOG } : {}),
    ...(process.env.ORRERY_EMBEDDED_CONTEXT === "1" ? { embeddedContext: true } : {}),
    ...(process.env.ORRERY_MCP_OVER_ACP === "1" ? { mcpOverAcp: true } : {}),
  });
  const stream = stdioAcpStream(process.stdin, process.stdout);
  const conn = agent.register(acp.agent({ name: "orrery-scripted-agent" })).connect(stream);
  await conn.closed;
}

main().catch((e) => {
  process.stderr.write(`scripted agent failed: ${e instanceof Error ? e.stack : String(e)}\n`);
  process.exit(1);
});
