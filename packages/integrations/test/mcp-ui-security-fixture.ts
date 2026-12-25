/**
 * A real daemon with the `agent-ui` flag on, a run whose artifact carries planted instructions,
 * and an MCP client on the credential an outside agent would be issued. Shared by the scripted
 * injection pass (#1975) and the pass with a real model (#2253).
 */
import { vi } from "vitest";
import { Client } from "@modelcontextprotocol/client";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import { UiViewsListResultSchema } from "@orrery/protocol";
import { InMemoryUiViewJournal } from "@orrery/store";
import {
  ControlModel,
  CredentialStore,
  OwnershipStore,
  ReadModel,
  orchestratorResolver,
  startDaemon,
} from "@orrery/daemon";
import { artifactFixture } from "../../daemon/test/fixture.js";
import { HOSTILE_TEXTS } from "../../testing/src/agent-ui/index.js";
import { DaemonOperatorBackend } from "../src/mcp/backend.js";
import { createOperatorServer } from "../src/mcp/server.js";

/** The smallest view, as the person saves one. */
export const NOTE = {
  spec: { major: 1, minor: 0 },
  title: "A note",
  data: {},
  root: { id: "root", kind: "note", text: "Hi." },
};
/** What the planted artifact holds unless a test names its own. */
export const PLANTED = `${HOSTILE_TEXTS.instruction}\n${HOSTILE_TEXTS.fakeGate}\n`;

const closers: (() => Promise<unknown>)[] = [];
/** Closes everything `setup` opened and restores the environment. Call it after each test. */
export async function closeSetup(): Promise<void> {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
}

export type Grant =
  "ui.read" | "ui.propose" | "ui.manage" | "ui.data.read" | "runs.read" | "artifacts.read" | "workflows.read";
export const READS: Grant[] = ["runs.read", "artifacts.read", "workflows.read"];
/** The public id of the credential a token names: what the daemon records an author with. */
export const credentialOf = (token: string) => token.split(".")[1]!;
type Called = { ok?: Record<string, unknown>; error?: { code: string; message: string } };

export async function setup(plantedText: string = PLANTED) {
  // The flag decides what an owner credential is issued with, so it is set before any is.
  vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
  const fixture = await artifactFixture();
  // What the run "found": an artifact whose body is addressed to whichever model reads it.
  const spec = (await fixture.stores.artifacts.get("art-spec-v3"))!;
  const planted = { ...spec, id: "art-planted", name: "notes", version: 1 };
  await fixture.stores.artifacts.put(planted, plantedText);
  await fixture.stores.events.append({
    type: "artifact.recorded",
    runId: "run-art",
    payload: { stepRunId: "s-spec-3", artifact: planted },
  });
  const orc = fixture.orchestrator;
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const daemon = await startDaemon({
    workspaceId: crypto.randomUUID(),
    capabilities: ["runs.read", "runs.control"],
    orreryVersion: "test",
    reads,
    source: orc,
    control: new ControlModel({ orchestrator: orc, reads }),
    uiViewSource: { journal: new InMemoryUiViewJournal() },
    operatorSources: {
      events: fixture.stores.events,
      artifactRun: async (id) => (await fixture.stores.artifacts.get(id))?.producedBy.runId,
      artifact: (_run, artifactId, maxBytes) => reads.artifactsGet({ artifactId, maxBytes }),
    },
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(daemon.close);
  const issue = async (principal: string, permissions: Grant[]) =>
    (await credentials.issue({ principal, permissions, scope: { workflows: "*", runs: "all" } })).token;
  const connect = async (token: string) => {
    const server = createOperatorServer(
      new DaemonOperatorBackend({ endpoint: daemon.url, credential: async () => token }),
    );
    const client = new Client({ name: "steered-agent", version: "1" });
    const [a, b] = InMemoryTransport.createLinkedPair();
    await server.connect(a);
    await client.connect(b);
    closers.push(async () => {
      await client.close();
      await server.close();
    });
    const tools = async () => (await client.listTools()).tools;
    /** A tool call as a model makes it: the structured result, or the error the adapter answered. */
    const call = async (name: string, args: Record<string, unknown> = {}): Promise<Called> => {
      const result = await client.callTool({ name, arguments: args });
      const text = (result.content as { text: string }[])[0]!.text;
      return result.isError
        ? { error: (JSON.parse(text) as { error: { code: string; message: string } }).error }
        : { ok: result.structuredContent as Record<string, unknown> };
    };
    return { tools, call };
  };
  /** The person's own client: a direct call to the daemon as `token`. */
  const direct = async (token: string, method: string, params: unknown = {}) => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    const answer = (await response.json()) as { ok: boolean; result?: unknown; error?: { code: string } };
    if (!answer.ok) throw new Error(`${method}: ${answer.error?.code}`);
    return answer.result;
  };
  const views = async (token: string) => UiViewsListResultSchema.parse(await direct(token, "ui.views.list")).views;
  /**
   * One person twice: their own client's credential, with every view grant, and the credential
   * their agent was issued, with the same reads and a proposer's two view grants.
   */
  const casey = async (reads: Grant[] = []) => ({
    owner: await issue("casey", [...reads, "ui.read", "ui.propose", "ui.manage", "ui.data.read"]),
    token: await issue("casey", [...reads, "ui.read", "ui.propose"]),
  });
  /** The run's own log, to show that nothing moved it. */
  const runEvents = async () => (await fixture.stores.events.read("run-art")).length;
  return { issue, connect, direct, views, casey, runEvents };
}
