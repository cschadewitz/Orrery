/**
 * `peers.steer` (#1854, protocol 2.103): an operator's guidance into a step's running turn, through
 * the engine's live delivery the daemon is handed. Listed only with the flag on, a peer source and
 * control; `runs.control` on the run, audited as a mutation; a run the caller cannot see is
 * `RUN_NOT_FOUND`. Synthetic credentials and ids only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PEERS_STEER_METHOD, PeersSteerResultSchema, PROTOCOL_VERSION, type PeersSteerParams } from "@orrery/protocol";
import { FakePeerService } from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message: string } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(options: { control?: boolean; steer?: boolean } = {}) {
  const { orchestrator: orc, stores } = emptyFixture();
  for (const runId of ["run-mine", "run-other"])
    await stores.events.append({
      type: "run.created",
      runId,
      payload: { workflowId: "team", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
    });
  const ownership = new OwnershipStore();
  ownership.record("run-mine", "bot");
  ownership.record("run-other", "eve");
  const credentials = new CredentialStore();
  const tokens = {
    bot: (await credentials.issue({ principal: "bot", preset: "client" })).token,
    reader: (
      await credentials.issue({
        principal: "reader",
        permissions: ["runs.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };
  const seen: { params: PeersSteerParams; principalId: string }[] = [];
  const audit = new MemoryAuditSink();
  const reads = new ReadModel({ orchestrator: orc });
  const control = options.control !== false;
  const daemon = await startDaemon({
    capabilities: control ? ["runs.read", "runs.control"] : ["runs.read"],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(control ? { control: new ControlModel({ orchestrator: orc, reads }) } : {}),
    peersSource: { service: new FakePeerService() },
    ...(options.steer === false
      ? {}
      : {
          peerSteer: async (params: PeersSteerParams, principalId: string) => {
            seen.push({ params, principalId });
            return { outcome: "steered" as const };
          },
        }),
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orc), audit },
  });
  closers.push(() => daemon.close());
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  return { call, tokens, seen, audit };
}

describe("peers.steer (2.103)", () => {
  it("is listed with control and the engine's live delivery, and goes to it as the caller", async () => {
    const { call, tokens, seen, audit } = await setup();
    const hello = await call(tokens.bot, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toContain(PEERS_STEER_METHOD);
    const answer = await call(tokens.bot, PEERS_STEER_METHOD, {
      runId: "run-mine",
      stepRunId: "step-1",
      text: "check the tests",
    });
    expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
    expect(PeersSteerResultSchema.parse(answer.result)).toEqual({ outcome: "steered" });
    expect(seen).toEqual([
      { params: { runId: "run-mine", stepRunId: "step-1", text: "check the tests" }, principalId: "bot" },
    ]);
    // Audited as a mutation, without the text.
    const record = audit.records.find((r) => r.operation === PEERS_STEER_METHOD);
    expect(record).toMatchObject({ outcome: "succeeded", target: { runId: "run-mine" } });
    expect(JSON.stringify(audit.records)).not.toContain("check the tests");
  });

  it("hides a run the caller cannot see, and refuses one it may only read", async () => {
    const { call, tokens, seen } = await setup();
    const hidden = await call(tokens.bot, PEERS_STEER_METHOD, { runId: "run-other", stepRunId: "s", text: "x" });
    expect(hidden.error?.code).toBe("RUN_NOT_FOUND");
    const reader = await call(tokens.reader, PEERS_STEER_METHOD, { runId: "run-mine", stepRunId: "s", text: "x" });
    expect(reader.ok).toBe(false);
    expect(seen).toEqual([]);
  });

  it("refuses empty or oversized guidance before it reaches the engine", async () => {
    const { call, tokens, seen } = await setup();
    expect((await call(tokens.bot, PEERS_STEER_METHOD, { runId: "run-mine", stepRunId: "s", text: "" })).ok).toBe(
      false,
    );
    const big = "x".repeat(16_385);
    expect((await call(tokens.bot, PEERS_STEER_METHOD, { runId: "run-mine", stepRunId: "s", text: big })).ok).toBe(
      false,
    );
    expect(seen).toEqual([]);
  });

  it("is not served read-only, without the engine's delivery, or with the flag off", async () => {
    for (const options of [{ control: false }, { steer: false }]) {
      const { call, tokens } = await setup(options);
      const hello = await call(tokens.bot, "hello", { client: "test", protocol: PROTOCOL_VERSION });
      expect(hello.result!.methods).not.toContain(PEERS_STEER_METHOD);
    }
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const { call, tokens } = await setup();
    const hello = await call(tokens.bot, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).not.toContain(PEERS_STEER_METHOD);
  });
});
