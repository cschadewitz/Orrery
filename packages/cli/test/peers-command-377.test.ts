/**
 * `orrery peers` (#377): the operator's read of peer collaboration through the running daemon,
 * against the in-memory `FakePeerService`. Output and denial cases; synthetic credentials only.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join as joinPath } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { derivedPeerIdempotencyKey, peerRunScopeId, type PeerCaller, type PeerRegistration } from "@orrery/core";
import {
  PeersMessagesGetResultSchema,
  PeersMessagesListResultSchema,
  PeersParticipantsListResultSchema,
} from "@orrery/protocol";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { FakePeerService } from "@orrery/testing";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../../daemon/src/auth/index.js";
import { emptyFixture } from "../../daemon/test/fixture.js";
import { messageDetail, messageLine, participantLine, peersCommand } from "../src/commands/peers.js";
import { main } from "../src/main.js";
import type { CommandContext } from "../src/commands/index.js";

const workspace = { hostId: "local", cwd: "/work/peers", repo: "peers", branch: "main" };
const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

function context(positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const ctx: CommandContext = {
    cwd: process.cwd(),
    flags,
    positionals,
    out: (line) => out.push(line),
    err: (line) => out.push(line),
  };
  return { ctx, out };
}

async function daemon(options: { peers?: boolean; control?: boolean; runIds?: string[] } = {}) {
  const { orchestrator: orc, stores } = emptyFixture();
  for (const runId of ["run-root", "run-other", ...(options.runIds ?? [])])
    await stores.events.append({
      type: "run.created",
      runId,
      payload: { workflowId: "team", workflowVersion: "1", workspace, vars: {} },
    });
  const ownership = new OwnershipStore();
  ownership.record("run-root", "bot");
  const credentials = new CredentialStore();
  const tokens = {
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    eve: (await credentials.issue({ principal: "eve", preset: "client" })).token,
  };
  const service = new FakePeerService({ clock: () => Date.parse("2026-12-10T09:00:00.000Z") });
  const scope = { kind: "run" as const, scopeId: peerRunScopeId("run-root"), rootRunId: "run-root" };
  const join = async (name: string, extra: Partial<PeerRegistration> = {}): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: "run-root", delegationId: `step-${name}`, nodeId: name },
      groups: ["build-team"],
      label: name,
      ownerPrincipalId: "laptop",
      attempt: { stepRunId: `step-${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
      ...extra,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const reads = new ReadModel({ orchestrator: orc });
  const handle = await startDaemon({
    capabilities: options.control ? ["runs.read", "runs.control"] : ["runs.read"],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.control ? { control: new ControlModel({ orchestrator: orc, reads }) } : {}),
    ...(options.peers === false ? {} : { peersSource: { service } }),
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orc) },
  });
  closers.push(() => handle.close());
  vi.stubEnv("ORRERY_DAEMON_TOKEN", tokens.owner);
  return { url: handle.url, service, join, tokens };
}

describe("orrery peers", () => {
  it("says the feature is off with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(peersCommand(context(["list", "run-root"]).ctx, "http://127.0.0.1:1")).rejects.toThrow(
      /peer collaboration is off/,
    );
  });

  it("says when no daemon answers, and when the daemon serves no peers", async () => {
    await expect(peersCommand(context(["list", "run-root"]).ctx, "http://127.0.0.1:1")).rejects.toThrow(
      /no daemon answers/,
    );
    const { url } = await daemon({ peers: false });
    await expect(peersCommand(context(["list", "run-root"]).ctx, url)).rejects.toThrow(/serves no peer collaboration/);
  });

  it("lists participants, messages with each recipient's state, and one message's body", async () => {
    const { url, service, join } = await daemon();
    const api = await join("api", { role: "backend" });
    const web = await join("web", { deliveryMode: "checkpoint" });
    const sent = await service.send(api, {
      to: [web.participantId],
      body: "which port?\nsecond line",
      kind: "question",
      idempotencyKey: derivedPeerIdempotencyKey(api.participantId, 1, "c1"),
    });

    const list = context(["list", "run-root"]);
    expect(await peersCommand(list.ctx, url)).toBe(0);
    expect(list.out[0]).toMatch(/^as of /);
    expect(list.out[1]).toContain(`${api.participantId}  api (backend)  idle  tools  gen 1  queue 0  api in run-root`);
    expect(list.out[2]).toContain("web  idle  checkpoint  gen 1  queue 1 (oldest 2026-12-10T09:00:00.000Z)");

    const messages = context(["messages", "run-root"]);
    expect(await peersCommand(messages.ctx, url)).toBe(0);
    expect(messages.out).toHaveLength(1);
    expect(messages.out[0]).toContain(
      `${sent.messageId}  question  from api ${api.participantId.slice(-6)} gen 1  23 B`,
    );
    expect(messages.out[0]).toContain(`to web ${web.participantId.slice(-6)}: pending`);
    expect(messages.out[0]).not.toContain("which port");

    const show = context(["show", sent.messageId], { run: "run-root" });
    expect(await peersCommand(show.ctx, url)).toBe(0);
    expect(show.out).toContain("    which port?");
    expect(show.out).toContain("    second line");
    expect(show.out.some((line) => line.includes("it grants nothing"))).toBe(true);

    const asJson = context(["list", "run-root"], { json: true });
    await peersCommand(asJson.ctx, url);
    expect(JSON.parse(asJson.out.join("\n")).participants).toHaveLength(2);
  });

  it("writes terminal controls in agent-written text as visible escapes, and leaves JSON as is", async () => {
    const { url, service, join } = await daemon();
    const api = await join("api");
    const web = await join("web");
    // Synthetic hostile text: an ANSI clear-screen, a C1 CSI, a carriage return, a bell, and a
    // right-to-left override that would reorder the line.
    const hostile = "a\u001b[2Jb\u009bc\rd\u0007e\u202ef\u2066g";
    const body = `first ${hostile}\nsecond\tline`;
    const sent = await service.send(api, {
      to: [web.participantId],
      body,
      idempotencyKey: derivedPeerIdempotencyKey(api.participantId, 1, "c1"),
    });

    const show = context(["show", sent.messageId], { run: "run-root" });
    expect(await peersCommand(show.ctx, url)).toBe(0);
    expect(show.out).toContain("    first a\\u001b[2Jb\\u009bc\\u000dd\\u0007e\\u202ef\\u2066g");
    expect(show.out).toContain("    second\\u0009line");

    // Every free-text field an agent or another daemon writes, through every human formatter
    // (closed sets such as close reasons are refused by the schema before they are shown).
    const json = (flags: CommandContext["flags"], ...positionals: string[]) => {
      const run = context(positionals, { ...flags, json: true });
      return peersCommand(run.ctx, url).then(() => JSON.parse(run.out.join("\n")) as unknown);
    };
    const { participants } = PeersParticipantsListResultSchema.parse(await json({}, "list", "run-root"));
    const { messages } = PeersMessagesListResultSchema.parse(await json({}, "messages", "run-root"));
    const message = PeersMessagesGetResultSchema.parse(await json({ run: "run-root" }, "show", sent.messageId));
    // JSON keeps the body exactly as sent: escaping is for the terminal only.
    expect(message.message.body).toBe(body);

    const participant = {
      ...participants[0]!,
      label: `lab${hostile}`,
      role: `role${hostile}`,
      nodeId: `node${hostile}`,
      branchKey: `branch${hostile}`,
      bridgedFrom: { workspaceId: `ws${hostile}` },
    };
    const name = () => `name${hostile}`;
    const summary = messages[0]!;
    const detail = {
      ...message.message,
      group: `group${hostile}`,
      artifactRefs: [{ artifactId: `art${hostile}`, runId: `run${hostile}` }],
    };
    const lines = [
      participantLine(participant),
      ...messageLine(summary, name).split("\n"),
      ...messageDetail(detail, name),
    ];
    // eslint-disable-next-line no-control-regex -- matching control characters is the point here
    const raw = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/;
    for (const line of lines) expect(line).not.toMatch(raw);
    expect(lines[0]).toContain("laba\\u001b[2Jb");
  });

  it("says a run tree has no participants, with the run id escaped like any other text", async () => {
    // Synthetic hostile run id: an ANSI clear-screen and a right-to-left override.
    const hostile = "run-\u001b[2Jx\u202ey";
    const { url } = await daemon({ runIds: [hostile] });
    const empty = context(["list", "run-other"]);
    expect(await peersCommand(empty.ctx, url)).toBe(0);
    expect(empty.out).toEqual(["no peer participants in run-other's run tree"]);

    const escaped = context(["list", hostile]);
    expect(await peersCommand(escaped.ctx, url)).toBe(0);
    expect(escaped.out).toEqual(["no peer participants in run-\\u001b[2Jx\\u202ey's run tree"]);
  });

  it("filters by state, pages with a cursor, and refuses an unknown state", async () => {
    const { url, service, join } = await daemon();
    const a = await join("a");
    const b = await join("b");
    for (let i = 0; i < 3; i++)
      await service.send(a, {
        to: [b.participantId],
        body: `m${i}`,
        idempotencyKey: derivedPeerIdempotencyKey(a.participantId, 1, `c${i}`),
      });
    const page = context(["messages", "run-root"], { limit: "2" });
    await peersCommand(page.ctx, url);
    expect(page.out.at(-1)).toBe("more: --cursor 2");
    const none = context(["messages", "run-root"], { state: "acknowledged" });
    await peersCommand(none.ctx, url);
    expect(none.out).toEqual(["no peer messages match"]);
    await expect(peersCommand(context(["messages", "run-root"], { state: "read" }).ctx, url)).rejects.toThrow(
      /--state must be one of pending/,
    );
  });

  it("takes --participant, --state, --limit and --cursor from the real command line", async () => {
    const { url, service, join } = await daemon();
    const a = await join("a");
    const b = await join("b");
    const c = await join("c");
    for (let i = 0; i < 3; i++)
      await service.send(a, {
        to: [b.participantId],
        body: `m${i}`,
        idempotencyKey: derivedPeerIdempotencyKey(a.participantId, 1, `c${i}`),
      });
    await service.send(a, {
      to: [c.participantId],
      body: "to c",
      idempotencyKey: derivedPeerIdempotencyKey(a.participantId, 1, "c-c"),
    });
    vi.stubEnv("ORRERY_DAEMON_URL", url);
    const dir = await mkdtemp(joinPath(tmpdir(), "orrery-peers-cli-"));
    closers.push(() => rm(dir, { recursive: true, force: true }));
    const out: string[] = [];
    const err: string[] = [];
    vi.spyOn(process.stdout, "write").mockImplementation((chunk) => (out.push(String(chunk)), true));
    vi.spyOn(process.stderr, "write").mockImplementation((chunk) => (err.push(String(chunk)), true));
    closers.push(() => void vi.restoreAllMocks());
    const run = async (...argv: string[]) => {
      out.length = 0;
      err.length = 0;
      const code = await main(["peers", ...argv, "--cwd", dir]);
      return { code, out: out.join(""), err: err.join("") };
    };

    const first = await run(
      "messages",
      "run-root",
      "--participant",
      b.participantId,
      "--state",
      "pending",
      "--limit",
      "2",
    );
    expect(first.err).toBe("");
    expect(first.code).toBe(0);
    expect(first.out.match(/^msg_/gm)).toHaveLength(2);
    const cursor = /^more: --cursor (\S+)$/m.exec(first.out)?.[1];
    expect(cursor).toBeDefined();
    // The hint is a command that works.
    const rest = await run(
      "messages",
      "run-root",
      "--participant",
      b.participantId,
      "--limit",
      "2",
      "--cursor",
      cursor!,
    );
    expect(rest.code).toBe(0);
    expect(rest.out.match(/^msg_/gm)).toHaveLength(1);
    expect(rest.out).not.toContain("more:");
    expect((await run("messages", "run-root", "--state", "acknowledged")).out).toBe("no peer messages match\n");

    for (const bad of ["2x", "abc", "0", "201", "1.5"]) {
      const refused = await run("messages", "run-root", "--limit", bad);
      expect(refused.code, bad).toBe(1);
      expect(refused.err, bad).toContain(
        `error [CONFIG_INVALID]: --limit must be a whole number from 1 to 200, not '${bad}'`,
      );
    }
  });

  it("prints show --json as the whole result, like list and messages", async () => {
    const { url, service, join } = await daemon();
    const a = await join("a");
    const b = await join("b");
    const sent = await service.send(a, {
      to: [b.participantId],
      body: "hello",
      idempotencyKey: derivedPeerIdempotencyKey(a.participantId, 1, "c1"),
    });
    const show = context(["show", sent.messageId], { run: "run-root", json: true });
    expect(await peersCommand(show.ctx, url)).toBe(0);
    const printed = JSON.parse(show.out.join("\n")) as unknown;
    expect(PeersMessagesGetResultSchema.parse(printed)).toEqual(printed);
    expect(printed).toMatchObject({ message: { messageId: sent.messageId, body: "hello" } });
  });

  it("prints a queue the daemon cannot see as unknown, never 0, and says how a participant closed", () => {
    const base = {
      participantId: "ppt_" + "A".repeat(26),
      label: "far",
      groups: ["build-team"],
      runId: "run-root",
      nodeId: "far",
      stepRunId: "step-far",
      generation: 2,
      deliveryMode: "tools" as const,
      presence: "unknown" as const,
      state: "registered" as const,
      steer: true,
      queueDepth: null,
    };
    const unknown = participantLine(base);
    expect(unknown).toContain("queue unknown");
    expect(unknown).not.toMatch(/queue 0/);
    expect(unknown).toContain("tools+steer  gen 2");
    expect(participantLine({ ...base, queueDepth: 3, oldestPendingAt: null })).toContain("queue 3 (oldest unknown)");
    expect(participantLine({ ...base, queueDepth: 0 })).toMatch(/queue 0 {2}/);
    const closed = participantLine({
      ...base,
      presence: "terminal",
      state: "closed" as const,
      closeReason: "step-completed",
      queueDepth: 0,
      lastReceivedAt: "2026-12-10T09:05:00.000Z",
      bridgedFrom: { workspaceId: "ws-remote" },
    });
    expect(closed).toContain("terminal closed (step-completed)");
    expect(closed).toContain("last received 2026-12-10T09:05:00.000Z");
    expect(closed).toContain("bridged from ws-remote");
  });

  it("answers a hidden run and a guessed message as not found, and needs its arguments", async () => {
    const { url, tokens, join } = await daemon();
    await join("a");
    vi.stubEnv("ORRERY_DAEMON_TOKEN", tokens.eve);
    await expect(peersCommand(context(["list", "run-root"]).ctx, url)).rejects.toThrow(/run run-root not found/);
    vi.stubEnv("ORRERY_DAEMON_TOKEN", tokens.owner);
    await expect(
      peersCommand(context(["show", "msg_" + "Z".repeat(26)], { run: "run-root" }).ctx, url),
    ).rejects.toThrow(/no such peer or message/);
    await expect(peersCommand(context(["show", "msg_x"]).ctx, url)).rejects.toThrow(/--run <runId>/);
    await expect(peersCommand(context(["list"]).ctx, url)).rejects.toThrow(/a run id/);
    await expect(peersCommand(context(["nope"]).ctx, url)).rejects.toThrow(/unknown peers command/);
  });
});

describe("orrery peers cancel (2.101)", () => {
  it("cancels the deliveries not yet received and says how many", async () => {
    const { url, service, join } = await daemon({ control: true });
    const a = await join("a");
    const b = await join("b");
    const c = await join("c");
    const sent = await service.send(a, {
      to: [b.participantId, c.participantId],
      body: "stop the build",
      idempotencyKey: derivedPeerIdempotencyKey(a.participantId, 1, "c1"),
    });
    const batch = await service.claim(b, { via: "tools" });
    await service.confirm(b, batch.claimId!);

    const cancel = context(["cancel", sent.messageId], { run: "run-root" });
    expect(await peersCommand(cancel.ctx, url)).toBe(0);
    expect(cancel.out[0]).toBe(`cancelled 1 delivery of ${sent.messageId}; 1 already received or ended`);
    expect(cancel.out[1]).toContain(`c ${c.participantId.slice(-6)}: cancelled (by operator`);
    expect(cancel.out[1]).toContain(`b ${b.participantId.slice(-6)}: received`);

    // Nothing left to cancel: the daemon's typed refusal, in its words.
    await expect(peersCommand(context(["cancel", sent.messageId], { run: "run-root" }).ctx, url)).rejects.toThrow(
      /already received or ended/,
    );
  });

  it("prints JSON, needs its arguments, and says when the daemon cannot cancel", async () => {
    const live = await daemon({ control: true });
    const a = await live.join("a");
    const b = await live.join("b");
    const sent = await live.service.send(a, {
      to: [b.participantId],
      body: "x",
      idempotencyKey: derivedPeerIdempotencyKey(a.participantId, 1, "c1"),
    });
    const asJson = context(["cancel", sent.messageId], { run: "run-root", json: true });
    await peersCommand(asJson.ctx, live.url);
    expect(JSON.parse(asJson.out.join("\n")).deliveries[0]).toMatchObject({
      state: "cancelled",
      cancelledBy: "operator",
    });
    await expect(peersCommand(context(["cancel"]).ctx, live.url)).rejects.toThrow(/needs a message id/);
    await expect(peersCommand(context(["cancel", sent.messageId]).ctx, live.url)).rejects.toThrow(/needs --run/);

    const readOnly = await daemon();
    await expect(
      peersCommand(context(["cancel", sent.messageId], { run: "run-root" }).ctx, readOnly.url),
    ).rejects.toThrow(/does not offer 'peers.messages.cancel'/);
  });
});
