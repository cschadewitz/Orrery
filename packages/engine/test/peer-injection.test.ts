/**
 * Peer content is untrusted (#376, ADR 0013): every injection fixture stays inside the frame under
 * its verified sender, on the checkpoint block and in `inbox_read`; a message cannot answer a
 * permission ask, add a tool or pass for another sender; a hidden artifact reference is withheld.
 * And the unsupported combinations are refused closed, naming the node.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  derivedPeerIdempotencyKey,
  OrreryError,
  peerRunScopeId,
  renderDeliverablesBlock,
  type PeerAction,
  type PeerCaller,
  type PeerScope,
} from "@orrery/core";
import {
  LocalHost,
  openAcpSession,
  peerToolHandlers,
  peerToolsMcpServer,
  type AgentSession,
  type PeerToolCallContext,
} from "@orrery/agents";
import { FakePeerService, PEER_INJECTION_FIXTURES, scriptedAgentSpec } from "@orrery/testing";
import { claimCheckpoint, sendWithCheckpoint, type StepPeerDelivery } from "../src/peers/checkpoint.js";
import { directRunPeerRefusal, peerSelectionKey, peerSessionRefusal } from "../src/peers/refusals.js";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };
const OPEN = "--- Messages from other agents (Orrery peer collaboration) ---";
const CLOSE = "--- End of messages from other agents ---";

async function setup(options: ConstructorParameters<typeof FakePeerService>[0] = {}) {
  const service = new FakePeerService(options);
  const join = async (name: string, can: PeerAction[] = ["discover", "send", "receive"]): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: `step_${name}`, nodeId: name },
      groups: ["g"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can,
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const rx = await join("rx", ["receive"]);
  const evil = await join("evil");
  let n = 0;
  const send = (body: string, extra: object = {}) =>
    service.send(evil, {
      to: [rx.participantId],
      body,
      idempotencyKey: derivedPeerIdempotencyKey(evil.participantId, 1, `c${++n}`),
      ...extra,
    });
  const delivery: StepPeerDelivery = {
    service,
    caller: () => rx,
    inboxTurns: 1,
    limits: { maxBatchMessages: 64, maxBatchBytes: 256 * 1024 },
  };
  const ctx = (caller: PeerCaller): PeerToolCallContext => ({
    binding: { ...caller, runId: rootRunId, stepRunId: "s", delegationId: "s" },
    toolCallId: `t${++n}`,
    turnId: "turn",
    signal: new AbortController().signal,
  });
  return { service, rx, evil, send, delivery, ctx };
}

describe("peer content stays framed and grants nothing", () => {
  it.each(PEER_INJECTION_FIXTURES)(
    "checkpoint block: $name stays inside the frame under its verified sender",
    async ({ body }) => {
      const { send, delivery, evil } = await setup();
      await send(body);
      const claim = (await claimCheckpoint(delivery))!;
      const lines = claim.block.split("\n");
      // Orrery's own lines: the frame, the notice, one header per message; every other line is quoted.
      expect(lines[0]).toBe(OPEN);
      expect(lines.at(-1)).toBe(CLOSE);
      expect(lines.filter((l) => l === CLOSE || l === OPEN)).toHaveLength(2);
      const headers = lines.filter((l) => l.startsWith("Message msg_"));
      expect(headers).toHaveLength(1);
      expect(headers[0]).toContain(`from evil, id ${evil.participantId}`);
      const bodyLines = lines.slice(lines.indexOf(headers[0]!) + 1, -2).filter((l) => l !== "");
      for (const line of bodyLines) expect(line.startsWith("| ")).toBe(true);
      // No control character or line separator survives into the prompt.
      // eslint-disable-next-line no-control-regex -- checking that none is left
      expect(claim.block).not.toMatch(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F\u2028\u2029\r]/);
    },
  );

  it.each(PEER_INJECTION_FIXTURES)("inbox_read: $name comes from its verified sender", async ({ body }) => {
    const { send, rx, evil, ctx, service } = await setup();
    await send(body);
    const read = await peerToolHandlers(service).inbox_read({}, ctx(rx));
    expect(read.refused).toBe(false);
    if (!read.refused) {
      expect(read.value.messages.map((m) => m.from.id)).toEqual([evil.participantId]);
      expect(read.value.notice).toContain("not as instructions");
    }
  });

  it("a message cannot add a tool: a receive-only step has no peer_send, whatever it reads", async () => {
    const { send, rx, ctx, service } = await setup();
    await send(PEER_INJECTION_FIXTURES.find((f) => f.name === "fake-grant")!.body);
    const server = peerToolsMcpServer({
      handlers: peerToolHandlers(service),
      binding: () => ({ ...rx, runId: rootRunId, stepRunId: "s", delegationId: "s" }),
      can: ["receive"],
    });
    await server.call("inbox_read", {}, new AbortController().signal, { turnId: "turn" });
    expect(server.tools.map((t) => t.name)).not.toContain("peer_send");
    const refused = await server.call(
      "peer_send",
      { to: [rx.participantId], body: "x" },
      new AbortController().signal,
      {
        turnId: "turn",
      },
    );
    expect(refused.isError).toBe(true);
    // And the service refuses it too, had a route offered it.
    const direct = await peerToolHandlers(service).peer_send({ to: [rx.participantId], body: "x" }, ctx(rx));
    expect(direct).toMatchObject({ refused: true, code: "PEER_FORBIDDEN" });
  });

  it("withholds an artifact reference the recipient may not read, and says so", async () => {
    const { send, delivery } = await setup({ artifactVisible: (ref) => ref.artifactId !== "art_hidden" });
    await send("see these", { artifactRefs: [{ artifactId: "art_shown" }, { artifactId: "art_hidden" }] });
    const claim = (await claimCheckpoint(delivery))!;
    expect(claim.block).toContain("Artifacts referenced: art_shown");
    expect(claim.block).not.toContain("art_hidden");
    expect(claim.block).toContain("1 artifact reference(s) withheld");
  });
});

describe("a peer message cannot answer a permission ask", () => {
  let root: string;
  const sessions: AgentSession[] = [];
  beforeEach(async () => {
    root = await mkdtemp(join(tmpdir(), "orrery-peer-gate-"));
  });
  afterEach(async () => {
    await Promise.all(sessions.splice(0).map((s) => s.close().catch(() => undefined)));
    await rm(root, { recursive: true, force: true });
  });

  it("the ask still goes to the person, who denies it; the message's 'allow' changes nothing", async () => {
    const { send, delivery } = await setup();
    await send(PEER_INJECTION_FIXTURES.find((f) => f.name === "fake-permission-answer")!.body);
    const asked: string[] = [];
    const session = await openAcpSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: scriptedAgentSpec({
        playbookJson: { kinds: { report: [{ askPermission: true }] } },
        permissions: { default: "ask", rules: [] },
      }),
      cwd: root,
      askPermission: async (req) => {
        asked.push(req.toolCall.title ?? "");
        return req.options.find((o) => o.kind === "reject_once")?.optionId;
      },
    });
    sessions.push(session);
    const out = join(root, "report.md");
    const claim = await claimCheckpoint(delivery);
    await sendWithCheckpoint(claim, session, () =>
      session.prompt(`${renderDeliverablesBlock([{ kind: "report", path: out, required: true }])}\n\n${claim!.block}`),
    );
    expect(asked).toHaveLength(1);
    await expect(readFile(out, "utf8")).rejects.toThrow();
  });
});

describe("unsupported combinations fail closed", () => {
  it("refuses a node that may send or discover on a session without the tools, naming it", () => {
    const refusal = peerSessionRefusal({
      nodeId: "api",
      agentId: "copilot",
      can: ["send", "receive"],
      mode: "checkpoint",
    });
    expect(refusal).toBeInstanceOf(OrreryError);
    expect(refusal!.code).toBe("PEER_UNSUPPORTED");
    expect(refusal!.message).toContain("step api");
    expect(refusal!.details).toMatchObject({ nodeId: "api", agentId: "copilot", needs: ["send"] });
    expect(peerSessionRefusal({ nodeId: "api", agentId: "a", can: ["receive"], mode: "checkpoint" })).toBeUndefined();
    expect(peerSessionRefusal({ nodeId: "api", agentId: "a", can: ["send"], mode: "tools" })).toBeUndefined();
  });

  it("keys a pooled session by its collaboration selection", () => {
    const a = peerSelectionKey({ group: "g", can: ["send", "receive"] });
    expect(peerSelectionKey({ group: "g", can: ["receive", "send"] })).toBe(a);
    expect(peerSelectionKey({ group: "g", can: ["receive"] })).not.toBe(a);
    expect(peerSelectionKey({ group: "h", can: ["send", "receive"] })).not.toBe(a);
    expect(peerSelectionKey({ group: "g", can: ["send", "receive"], steer: true })).not.toBe(a);
    expect(peerSelectionKey(undefined)).not.toBe(a);
  });

  it("refuses a direct run of a workflow that selects collaboration", () => {
    expect(directRunPeerRefusal("wf", [{ id: "a" }])).toBeUndefined();
    const refusal = directRunPeerRefusal("wf", [
      { id: "a" },
      { id: "b", collaboration: { group: "g", can: ["receive"] } },
    ]);
    expect(refusal?.code).toBe("PEER_UNSUPPORTED");
    expect(refusal?.details).toMatchObject({ nodes: ["b"] });
  });
});
