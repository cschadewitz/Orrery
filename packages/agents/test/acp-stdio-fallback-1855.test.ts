/**
 * The stdio stand-in for Orrery's own servers (#1855): an agent without MCP over ACP is given a
 * local server's `stdioFallback` in `session/new` (`orrery mcp --toolset peers`), with its
 * environment redacted; an agent that takes the relay, or one the session does not accept, is
 * never asked for it. Synthetic values only.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { scriptedAgentSpec } from "@orrery/testing";
import { LocalHost, openAcpSession, type AgentSession, type LocalMcpServer } from "../src/index.js";

const TOKEN = "orsess1.stk_0000000000000000000000000A.synthetic-secret";

let root: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "orrery-stdio-fallback-"));
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close().catch(() => undefined)));
  await rm(root, { recursive: true, force: true });
});

function peersServer(asked: { count: number }): LocalMcpServer {
  return {
    name: "orrery-peers",
    serverInfo: { name: "orrery-peers", version: "test" },
    tools: [],
    call: () => Promise.reject(new Error("not over the relay")),
    stdioFallback: () => {
      asked.count++;
      return Promise.resolve({
        command: "/usr/bin/node",
        args: ["/opt/orrery/cli.js", "mcp", "--toolset", "peers"],
        env: { ORRERY_DAEMON_URL: "http://127.0.0.1:1", ORRERY_SESSION_TOKEN: TOKEN },
      });
    },
  };
}

async function open(options: { mcpOverAcp: boolean; accept?: boolean }) {
  const asked = { count: 0 };
  const secrets: string[] = [];
  const sessionLog = join(root, "sessions.jsonl");
  const session = await openAcpSession({
    host: new LocalHost({ id: "local", type: "local" }),
    agent: scriptedAgentSpec({ playbookJson: { mcpOverAcp: options.mcpOverAcp }, sessionLog }),
    cwd: root,
    localMcpServers: [peersServer(asked)],
    relayLocalOnly: { servers: ["orrery-peers"], agent: () => options.accept ?? true },
    onSecretValues: (values) => secrets.push(...values),
  });
  sessions.push(session);
  const logged = (await readFile(sessionLog, "utf8"))
    .trim()
    .split("\n")
    .map(
      (line) => JSON.parse(line) as { mcpServers: { name: string; type?: string; command?: string; env?: string[] }[] },
    );
  return { session, asked, secrets, servers: logged[0]!.mcpServers };
}

describe("stdio stand-ins for Orrery's own servers (#1855)", () => {
  it("gives an agent without MCP over ACP the stand-in, and redacts its environment", async () => {
    const { session, asked, secrets, servers } = await open({ mcpOverAcp: false });
    expect(asked.count).toBe(1);
    expect(session.servedLocalMcpServers).toEqual(["orrery-peers"]);
    expect(servers).toEqual([
      {
        name: "orrery-peers",
        command: "/usr/bin/node",
        args: ["/opt/orrery/cli.js", "mcp", "--toolset", "peers"],
        env: ["ORRERY_DAEMON_URL", "ORRERY_SESSION_TOKEN"],
      },
    ]);
    expect(secrets).toContain(TOKEN);
  });

  it("relays to an agent with MCP over ACP and never asks for the stand-in", async () => {
    const { session, asked, servers } = await open({ mcpOverAcp: true });
    expect(asked.count).toBe(0);
    expect(session.servedLocalMcpServers).toEqual(["orrery-peers"]);
    expect(servers).toEqual([expect.objectContaining({ name: "orrery-peers", type: "acp" })]);
  });

  it("gives nothing to an agent the session does not accept", async () => {
    const { session, asked, servers } = await open({ mcpOverAcp: false, accept: false });
    expect(asked.count).toBe(0);
    expect(session.servedLocalMcpServers).toEqual([]);
    expect(servers).toEqual([]);
  });
});
