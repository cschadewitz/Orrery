/**
 * Two independent clients converge after they reconnect (#2368). A real daemon serves the peer reads
 * and `peers.changed` over the journal-backed service and a JSONL mailbox journal. Each client reads
 * only when it connects and when the daemon tells it something changed, as the app does. While
 * messages are sent, received and participants come and go, each loses its connection at another
 * moment, and the daemon is restarted over the same journal. In the end both show exactly what the
 * journal holds, and neither ever showed a participant or message the journal does not have.
 * Synthetic credentials and ids. Set ORRERY_PEER_CLIENTS_EVIDENCE to a path to keep the evidence.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { peerRunScopeId, type PeerCaller } from "@orrery/core";
import { JournalPeerService } from "@orrery/engine";
import { PEERS_CHANGED } from "@orrery/protocol";
import { JsonlMailboxJournal } from "@orrery/store";
import { peerCheck, writePeerCheckEvidence } from "@orrery/testing";
import { ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

const ROOT = "run-two-clients";
const scope = { kind: "run" as const, scopeId: peerRunScopeId(ROOT), rootRunId: ROOT };
/** Smaller than the traffic, so every read pages. */
const PAGE = 5;
const closers: (() => Promise<unknown> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

interface Shown {
  participants: Record<string, string>;
  messages: Record<string, string[]>;
}

/** What a client shows of the wire's answers: each participant's state, each message's delivery states. */
class Client {
  shown: Shown = { participants: {}, messages: {} };
  readonly everShown = new Set<string>();
  repeats = 0;
  reads = 0;
  reconnects = -1;
  private socket: WebSocket | undefined;
  private reading: Promise<void> | undefined;
  private again = false;

  constructor(
    private readonly at: () => { url: string; socketUrl: string },
    private readonly token: string,
  ) {}

  async connect(): Promise<void> {
    const socket = new WebSocket(this.at().socketUrl, ["orrery.v1"], {
      headers: { authorization: `Bearer ${this.token}` },
    });
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    this.socket = socket;
    await new Promise<void>((resolve) => {
      socket.on("message", (bytes: Buffer) => {
        const frame = JSON.parse(bytes.toString("utf8")) as { kind: string; id?: number; method?: string };
        if (frame.kind === "response" && frame.id === 1) resolve();
        if (frame.method === PEERS_CHANGED && this.socket === socket) this.changed();
      });
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} }));
    });
    this.reconnects++;
    // Nothing is replayed for what changed meanwhile: a reconnected client reads again.
    this.changed();
  }

  /** The connection is lost, with no goodbye; a read under way is let finish or fail. */
  async drop(): Promise<void> {
    const socket = this.socket;
    this.socket = undefined;
    socket?.terminate();
    await this.reading;
  }

  private changed(): void {
    if (this.reading) return void (this.again = true);
    this.reading = (async () => {
      do {
        this.again = false;
        // A read cut off with the connection shows nothing; the next connection reads again.
        await this.read().catch(() => undefined);
      } while (this.again && this.socket);
    })().finally(() => (this.reading = undefined));
  }

  private async read(): Promise<void> {
    const call = async (method: string, params: object) => {
      const response = await fetch(`${this.at().url}/rpc`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: `Bearer ${this.token}` },
        body: JSON.stringify({ kind: "request", id: 1, method, params: { runId: ROOT, ...params } }),
      });
      const answer = (await response.json()) as { ok: boolean; result: Record<string, unknown>; error?: unknown };
      if (!answer.ok) throw new Error(JSON.stringify(answer.error));
      return answer.result;
    };
    const { participants } = (await call("peers.participants.list", {})) as {
      participants: { participantId: string; state: string }[];
    };
    const messages: { messageId: string; deliveries: { recipient: string; state: string }[] }[] = [];
    let cursor: string | undefined;
    do {
      const page = (await call("peers.messages.list", { limit: PAGE, ...(cursor ? { cursor } : {}) })) as {
        messages: typeof messages;
        nextCursor?: string;
      };
      messages.push(...page.messages);
      cursor = page.nextCursor;
    } while (cursor);
    this.reads++;
    const ids = [...participants.map((p) => p.participantId), ...messages.map((m) => m.messageId)];
    if (new Set(ids).size !== ids.length) this.repeats++;
    for (const id of ids) this.everShown.add(id);
    this.shown = {
      participants: Object.fromEntries(participants.map((p) => [p.participantId, p.state])),
      messages: Object.fromEntries(
        messages.map((m) => [m.messageId, m.deliveries.map((d) => `${d.recipient}:${d.state}`).sort()]),
      ),
    };
  }
}

describe("two clients of one daemon (#2368)", () => {
  it("converge on the journal after each reconnects and the daemon restarts, with no phantom ever shown", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-two-clients-"));
    closers.push(() => rm(dir, { recursive: true, force: true }));
    const { orchestrator, stores } = emptyFixture();
    await stores.events.append({
      type: "run.created",
      runId: ROOT,
      payload: { workflowId: "team", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
    });
    const ownership = new OwnershipStore();
    ownership.record(ROOT, "bot");
    const credentials = new CredentialStore();
    const laptop = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
    const bot = (await credentials.issue({ principal: "bot", preset: "client" })).token;

    const start = async () => {
      const service = new JournalPeerService({ journal: new JsonlMailboxJournal(dir) });
      const daemon = await startDaemon({
        capabilities: ["runs.read"],
        orreryVersion: "test",
        reads: new ReadModel({ orchestrator }),
        source: orchestrator,
        peersSource: { service },
        auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orchestrator) },
      });
      closers.push(() => daemon.close().catch(() => undefined));
      return { service, daemon };
    };
    let now = await start();
    const at = () => ({ url: now.daemon.url, socketUrl: now.daemon.socketUrl! });
    const one = new Client(at, laptop);
    const two = new Client(at, bot);
    closers.push(
      () => one.drop(),
      () => two.drop(),
    );

    const join_ = async (name: string): Promise<PeerCaller> => {
      const p = await now.service.register({
        scope,
        binding: { kind: "step", runId: ROOT, delegationId: `step-${name}`, nodeId: name },
        groups: ["team"],
        label: name,
        ownerPrincipalId: "bot",
        attempt: { stepRunId: `step-${name}` },
        can: ["discover", "send", "receive"],
        deliveryMode: "tools",
        steer: false,
        inboxTurns: 1,
      });
      return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
    };
    let sent = 0;
    /** `count` messages from `from` to `to`, of which `to` receives the first few. */
    const talk = async (from: PeerCaller, to: PeerCaller, count: number) => {
      for (let i = 0; i < count; i++)
        await now.service.send(from, { to: [to.participantId], body: "hello", idempotencyKey: `m${sent++}` });
      const batch = await now.service.claim(to, { via: "tools", maxMessages: 3 });
      if (batch.claimId) await now.service.confirm(to, batch.claimId);
    };
    const journal = async (): Promise<Shown> => {
      const state = await new JsonlMailboxJournal(dir).state(scope.scopeId);
      return {
        participants: Object.fromEntries(Object.values(state.participants).map((p) => [p.participantId, p.state])),
        messages: Object.fromEntries(
          Object.values(state.messages).map((m) => [
            m.envelope.messageId,
            Object.values(m.deliveries)
              .map((d) => `${d.recipient}:${d.state}`)
              .sort(),
          ]),
        ),
      };
    };
    const same = (a: Shown, b: Shown) => {
      const text = (s: Shown) =>
        JSON.stringify([Object.entries(s.participants).sort(), Object.entries(s.messages).sort()]);
      return text(a) === text(b);
    };
    const converged = async (...clients: Client[]) => {
      const truth = await journal();
      await vi
        .waitFor(() => expect(clients.every((c) => same(c.shown, truth))).toBe(true), { timeout: 10_000 })
        .catch(() => undefined);
      return clients.every((c) => same(c.shown, truth));
    };
    const check = peerCheck(
      "reconnect",
      "A real daemon over WebSocket and HTTP, the journal-backed service and a JSONL mailbox journal; two clients with their own credentials. The messages come from the service directly: no agents.",
    );

    const a = await join_("a");
    const b = await join_("b");
    await Promise.all([one.connect(), two.connect()]);
    await talk(a, b, 7);
    check.holds("both clients follow the traffic while connected", await converged(one, two));

    // One loses its connection while messages go on; the other does not.
    await one.drop();
    const stale = one.shown;
    const c = await join_("c");
    await talk(b, c, 6);
    await now.service.close({ scopeId: scope.scopeId, participantId: a.participantId, reason: "step-completed" });
    check.holds(
      "a client that lost its connection keeps what it had, and the other goes on",
      (await converged(two)) && one.shown === stale && !same(one.shown, two.shown),
    );
    // It reconnects in the middle of a burst, and the other drops in the same burst.
    await Promise.all([talk(c, b, 6), one.connect(), two.drop()]);
    check.holds("the reconnected client catches up", await converged(one));

    // The daemon stops with one client gone, and starts again over the same journal.
    await one.drop();
    await now.daemon.close();
    now = await start();
    const resumed = await now.service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: b.participantId,
      attempt: { stepRunId: "step-b-2" },
      deliveryMode: "tools",
    });
    const b2 = { ...b, generation: resumed.generation };
    await Promise.all([two.connect(), talk(b2, c, 4)]);
    await one.connect();
    await talk(c, b2, 3);
    check.holds(
      "both converge on the journal after a daemon restart and their own reconnects",
      await converged(one, two),
    );

    const truth = await journal();
    const real = new Set([...Object.keys(truth.participants), ...Object.keys(truth.messages)]);
    const phantoms = [one, two].flatMap((client) => [...client.everShown].filter((id) => !real.has(id)));
    check.holds("no client ever showed a participant or message the journal does not hold", phantoms.length === 0);
    check.holds("no read showed one participant or message twice", one.repeats + two.repeats === 0);
    check.holds("a new generation is the same participant, not a further one", real.size === 3 + sent);

    const evidence = check.evidence(
      {
        clients: 2,
        reconnects: one.reconnects + two.reconnects,
        "daemon restarts": 1,
        participants: Object.keys(truth.participants).length,
        messages: Object.keys(truth.messages).length,
        "full reads": one.reads + two.reads,
      },
      { "messages per page": PAGE },
    );
    await writePeerCheckEvidence(process.env.ORRERY_PEER_CLIENTS_EVIDENCE, evidence);
    expect(evidence.invariants.filter((i) => !i.held)).toEqual([]);
  }, 60_000);
});
