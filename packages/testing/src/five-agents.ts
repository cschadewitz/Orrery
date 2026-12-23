/**
 * The five-agent proof of peer collaboration (#1856, #377 C5; experimental flag `peer-collaboration`):
 * five participants in one group, a question, two answers, a report to all, and a seeded driver
 * that injects faults while the conversation runs. It drives any `PeerService`: `FakePeerService`
 * here, workstream A's `JournalPeerService` over a JSONL journal when it is wired in (see
 * "Wiring" below). The run returns an evidence object, which `writeFiveAgentEvidence` writes as
 * JSON and the operator guide's report (C6) is generated from.
 *
 * The five, as plan §C5 names them:
 *
 * - `planner-a` and `planner-b`: two visits of the same configured agent (`planner`), so two
 *   distinct addresses for one agent id;
 * - `scribe`: a checkpoint-only agent (no tools), which receives at its next prompt. Its
 *   replacement case swaps in a session that reaches the inbox through the `orrery peers-mcp`
 *   shim, so its delivery mode becomes `tools` at the next generation;
 * - `ssh-worker`: an agent on an SSH host, the same mailbox reached through the tunnel;
 * - `delegate`: an agent in a run delegated to a second daemon, joined through the bridge
 *   (registered as a bridged participant; the cross-daemon leg runs when B6 lands).
 *
 * The task: `planner-a` asks `planner-b` and `ssh-worker`; both answer; `planner-a` reports the
 * result to all four; `scribe` takes it with its next prompt. `planner-b` accepts steering, and
 * one message is sent to it as a steer.
 *
 * Faults are ordered by `seed` (a small deterministic PRNG), so a failing seed reproduces. Who
 * each fault acts on is fixed where it matters, so no ordering can starve another case: only
 * `kill-sender-after-admission` closes `planner-a` and only `revoke-mid-delivery` closes
 * `ssh-worker`, which leaves `planner-b` (steer) and `scribe` (the shim) open for theirs.
 *
 * Every fault is required. Each has an explicit result: `passed` (applied, every invariant it
 * checked held), `failed`, or `skipped` with the reason (a daemon restart needs a durable journal
 * and a `restart` hook; dropping the delegation tunnel needs B6; a fault left out by `faults`).
 * The run's `status` is `failed` if any invariant broke, else `incomplete` if any required fault
 * was skipped, else `passed`. A skipped case is never a pass.
 *
 * This is synthetic proof (`level: "synthetic"`): the driver calls a `PeerService` directly, with
 * no agent processes, no daemon transport and no real tunnel. It checks the mailbox's contract
 * under the faults; it is not a native five-agent qualification of an installed Orrery, which
 * has to run the same cases through real agents, the journal and the bridge and say so with its
 * own level.
 *
 * Load figures state the test's size and make no latency promise.
 *
 * Wiring: pass `restart` to rebuild the service over the same journal (A4's `JournalPeerService`
 * with a `JsonlMailboxJournal`) and the driver kills the daemon at admission, claim, receipt and
 * acknowledgment; pass `dropTunnel` with B6's bridge, and `delegateOrigin` naming the real
 * participant on the second daemon the delegate mirrors. With both, and `level: "durable"`, a
 * run can reach `passed` (`packages/daemon/test/peers-five-agents-durable-1856.test.ts`).
 */
import { writeFile } from "node:fs/promises";
import {
  OrreryError,
  PEER_LIMIT_DEFAULTS,
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  type PeerCaller,
  type PeerDeliveryState,
  type PeerLimits,
  type PeerParticipant,
  type PeerRegistration,
  type PeerSendInput,
  type PeerService,
} from "@orrery/core";

/** The five, in registration order. */
export const FIVE_AGENT_LABELS = ["planner-a", "planner-b", "scribe", "ssh-worker", "delegate"] as const;
export type FiveAgentLabel = (typeof FIVE_AGENT_LABELS)[number];

/** Every fault the driver knows, in the plan's words. */
export const FIVE_AGENT_FAULTS = [
  "replay-send",
  "kill-sender-after-admission",
  "kill-recipient-at-claim",
  "replace-session-with-shim",
  "revoke-mid-delivery",
  "expire",
  "cancel-during-delivery",
  "fill-mailbox",
  "steer",
  "restart-daemon",
  "drop-tunnel",
] as const;
export type FiveAgentFault = (typeof FIVE_AGENT_FAULTS)[number];

export interface FiveAgentsOptions {
  service: PeerService;
  /** Moves the service's clock forward: expiry, rate windows. */
  advance: (ms: number) => void;
  seed: number;
  /** The root run the scope belongs to. Default `run-five-agents`. */
  rootRunId?: string;
  /** The limits the service was built with. Default: `service.limits` if it has them, else the defaults. */
  limits?: PeerLimits;
  /** Rebuild the service over the same durable journal, as a daemon restart would. */
  restart?: () => Promise<PeerService>;
  /**
   * Drop the delegation tunnel to the second daemon (B6). Answering a `FiveAgentsTunnel` lets the
   * driver prove the drop loses and doubles nothing: a message to the delegate stays pending while
   * the tunnel is down, and crosses once after it is restored, however often the bridge pumps.
   */
  dropTunnel?: () => Promise<void | FiveAgentsTunnel>;
  /**
   * The delegate's origin: the real participant on the second daemon it mirrors (B6), so the bridge
   * recognises it. Default: a synthetic origin no bridge serves.
   */
  delegateOrigin?: { workspaceId: string; remoteParticipantId: string };
  /** What the run proves (`FiveAgentsLevel`). Default `synthetic`. Never `native`: that is not this driver. */
  level?: Exclude<FiveAgentsLevel, "native">;
  /**
   * The daemon's sweeper pass over the scope, as it runs on time (expiry is written by it on a
   * journal-backed service). Called after the driver moves the clock for expiry.
   */
  sweep?: (scopeId: string) => Promise<unknown>;
  /** Restrict the faults, in the order given (still applied in seeded order when omitted). */
  faults?: readonly FiveAgentFault[];
}

/** A required case's result: applied and every invariant it checked held, applied and one broke, or not run. */
export type FiveAgentFaultResult = "passed" | "failed" | "skipped";

export interface FiveAgentFaultRecord {
  fault: FiveAgentFault;
  /** Every fault is part of the proof; a skipped required one leaves the run incomplete. */
  required: true;
  result: FiveAgentFaultResult;
  applied: boolean;
  /** What happened, or why it was skipped. */
  outcome: string;
}

/** `failed`: an invariant broke. `incomplete`: none broke, but a required case was skipped. */
export type FiveAgentsStatus = "passed" | "failed" | "incomplete";

/** The delegation tunnel, dropped (B6): what the `drop-tunnel` case drives once it is down. */
export interface FiveAgentsTunnel {
  /** One bridge pass: forward what waits for mirrors on each side. Never throws for a dropped tunnel. */
  forward(): Promise<void>;
  /** Bring the tunnel back. */
  restore(): Promise<void>;
  /** How many copies of the home message `messageId` reached the delegate's real participant. */
  copies(messageId: string): Promise<number>;
}

/**
 * What the evidence proves. `synthetic`: a driver against a `PeerService`, no agents, transport
 * or tunnel. `durable`: the same driver against A's `JournalPeerService` over a JSONL journal
 * (rebuilt from the file for the restart case), with the delegate served across B6's delegation
 * bridge from a second service, its tunnel dropped and restored; still no agent processes or
 * daemon transport. `native`: not this driver at all, but a real `orrery serve` with the flag on
 * running a workflow whose collaborating steps are real agent processes, each making its own peer
 * tool calls against a scripted stand-in model (`packages/cli/test/peers-native-1856.test.ts`);
 * the cases it cannot drive are recorded as skipped, with why.
 */
export type FiveAgentsLevel = "synthetic" | "durable" | "native";

/** For `native` evidence: the agent route and what stood in for the model. */
export interface FiveAgentsRoute {
  /** The session route the agents ran on, such as `claude-agent-sdk`. */
  driver: string;
  /** The agent program and its version, as it reported it. */
  agent: string;
  /** What answered for the model: never a real model at this level. */
  model: string;
}

export interface FiveAgentInvariant {
  name: string;
  held: boolean;
  detail?: string;
}

export interface FiveAgentsEvidence {
  kind: "orrery.peer-five-agents.evidence";
  version: 2;
  level: FiveAgentsLevel;
  seed: number;
  scopeId: string;
  /** The test's size. Not a latency promise. */
  size: { agents: number; messages: number; deliveries: number; faults: number };
  /** The five's labels (`FIVE_AGENT_LABELS`); at level `native`, the workflow's node ids. */
  participants: { label: string; generation: number; state: string; deliveryMode: string; bridged: boolean }[];
  faults: FiveAgentFaultRecord[];
  /** How many deliveries ended in each state. */
  states: Partial<Record<PeerDeliveryState, number>>;
  invariants: FiveAgentInvariant[];
  status: FiveAgentsStatus;
  /** The required cases that were skipped, by name. */
  missing: FiveAgentFault[];
  /** Level `native` only: the route the agents ran on. */
  route?: FiveAgentsRoute;
}

/** mulberry32: small, fast and the same everywhere, which is all a fault order needs. */
export function seededRandom(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function shuffled<T>(items: readonly T[], random: () => number): T[] {
  const out = [...items];
  for (let i = out.length - 1; i > 0; i--) {
    const j = Math.floor(random() * (i + 1));
    [out[i], out[j]] = [out[j]!, out[i]!];
  }
  return out;
}

const codeOf = (error: unknown): string | undefined => (error instanceof OrreryError ? error.code : undefined);

/** Run the conversation and the faults. Never throws for a fault; an invariant that broke says so. */
export async function runFiveAgents(options: FiveAgentsOptions): Promise<FiveAgentsEvidence> {
  let service = options.service;
  const random = seededRandom(options.seed);
  const rootRunId = options.rootRunId ?? "run-five-agents";
  const scope = { kind: "run" as const, scopeId: peerRunScopeId(rootRunId), rootRunId };
  const limits = options.limits ?? (service as Partial<{ limits: PeerLimits }>).limits ?? PEER_LIMIT_DEFAULTS;
  const invariants: FiveAgentInvariant[] = [];
  const check = (name: string, held: boolean, detail?: string): void => {
    invariants.push({ name, held, ...(detail === undefined ? {} : { detail }) });
  };
  let call = 0;
  const key = (from: PeerCaller): string =>
    derivedPeerIdempotencyKey(from.participantId, from.generation, `t${++call}`);

  /* ---------- the five ---------- */

  const base = (label: FiveAgentLabel, nodeId: string, extra: Partial<PeerRegistration> = {}): PeerRegistration => ({
    scope,
    binding: { kind: "step", runId: rootRunId, delegationId: `del-${label}`, nodeId },
    groups: ["five"],
    label,
    ownerPrincipalId: "operator",
    attempt: { stepRunId: `step-${label}-1`, agentId: nodeId === "planner" ? "planner" : label },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
    ...extra,
  });
  const registrations: Record<FiveAgentLabel, PeerRegistration> = {
    "planner-a": base("planner-a", "planner"),
    "planner-b": base("planner-b", "planner", { steer: true }),
    scribe: base("scribe", "scribe", { deliveryMode: "checkpoint" }),
    "ssh-worker": base("ssh-worker", "ssh-worker"),
    delegate: base("delegate", "delegate", {
      bridged: options.delegateOrigin ?? {
        workspaceId: "second-daemon",
        remoteParticipantId: "ppt_0000000000000000000000DGTE",
      },
    }),
  };
  const callers = {} as Record<FiveAgentLabel, PeerCaller>;
  const records = {} as Record<FiveAgentLabel, PeerParticipant>;
  for (const label of FIVE_AGENT_LABELS) {
    const participant = await service.register(registrations[label]);
    records[label] = participant;
    callers[label] = { scopeId: scope.scopeId, participantId: participant.participantId, generation: 1 };
  }
  const id = (label: FiveAgentLabel) => callers[label].participantId;
  check(
    "two visits of one agent have distinct addresses",
    id("planner-a") !== id("planner-b") &&
      records["planner-a"].attempt.agentId === records["planner-b"].attempt.agentId,
  );

  const send = (from: FiveAgentLabel, to: FiveAgentLabel[], body: string, extra: Partial<PeerSendInput> = {}) =>
    service.send(callers[from], { to: to.map(id), body, idempotencyKey: key(callers[from]), ...extra });
  /** Take one batch waiting for `label` and confirm it reached the agent. */
  const receive = async (label: FiveAgentLabel, via: "tools" | "checkpoint" | "steer" = "tools") => {
    const batch = await service.claim(callers[label], { via });
    if (batch.claimId) await service.confirm(callers[label], batch.claimId);
    return batch.messages;
  };
  /** Take everything waiting for `label`, the way its own delivery mode would. */
  const drain = async (label: FiveAgentLabel) => {
    const via = records[label].deliveryMode === "checkpoint" ? "checkpoint" : "tools";
    for (let round = 0; round < 128; round++) {
      const batch = await service.claim(callers[label], { via });
      if (!batch.claimId) return;
      await service.confirm(callers[label], batch.claimId);
    }
  };

  /* ---------- the conversation ---------- */

  const question = await send("planner-a", ["planner-b", "ssh-worker"], "Which port does the API listen on?", {
    kind: "question",
  });
  const toB = await receive("planner-b");
  const toSsh = await receive("ssh-worker");
  check(
    "both asked receive the question",
    toB.some((m) => m.messageId === question.messageId) && toSsh.some((m) => m.messageId === question.messageId),
  );
  await send("planner-b", ["planner-a"], "8080", { kind: "answer", inReplyTo: question.messageId });
  await send("ssh-worker", ["planner-a"], "8080 on the host as well", {
    kind: "answer",
    inReplyTo: question.messageId,
  });
  const answers = await receive("planner-a");
  check("the asker receives both answers", answers.filter((m) => m.inReplyTo === question.messageId).length === 2);
  await service.acknowledge(
    callers["planner-a"],
    answers.map((m) => m.messageId),
  );
  const reportInput = {
    to: (["planner-b", "scribe", "ssh-worker", "delegate"] as const).map(id),
    body: "Result: the API listens on 8080 everywhere.",
    kind: "status" as const,
    idempotencyKey: key(callers["planner-a"]),
  };
  const report = await service.send(callers["planner-a"], reportInput);
  const atPrompt = await receive("scribe", "checkpoint");
  check(
    "the checkpoint-only agent takes the report with its next prompt",
    atPrompt.some((m) => m.messageId === report.messageId),
  );

  /* ---------- the faults ---------- */

  const chosen = options.faults ?? shuffled(FIVE_AGENT_FAULTS, random);
  const faults: FiveAgentFaultRecord[] = [];
  /** Where this fault's own invariants start: its result is theirs. */
  let mark = 0;
  const heldSince = () => invariants.slice(mark).every((invariant) => invariant.held);
  const applied = (fault: FiveAgentFault, outcome: string) =>
    faults.push({ fault, required: true, result: heldSince() ? "passed" : "failed", applied: true, outcome });
  const skipped = (fault: FiveAgentFault, outcome: string) =>
    faults.push({ fault, required: true, result: "skipped", applied: false, outcome });
  const closed = new Set<FiveAgentLabel>();
  const open = (label: FiveAgentLabel) => !closed.has(label);
  /** An open recipient other than `not`, picked by the seed. */
  const pick = (not: FiveAgentLabel[], candidates: readonly FiveAgentLabel[] = FIVE_AGENT_LABELS) => {
    const pool = candidates.filter((label) => open(label) && !not.includes(label));
    return pool.length ? pool[Math.floor(random() * pool.length)] : undefined;
  };
  const tools = (label: FiveAgentLabel) => records[label].deliveryMode === "tools";
  /**
   * An open sender other than `not`, picked by the seed: never a checkpoint-only participant, which
   * has no tools to send with (the journal's reducer refuses it; #1856 integration). When no local
   * one is left, the delegate, unless `orDelegate` is false (it is the recipient): its mirror sends
   * here what the remote agent sends, as the bridge does.
   */
  const pickSender = (
    not: FiveAgentLabel[],
    candidates: readonly FiveAgentLabel[] = FIVE_AGENT_LABELS,
    orDelegate = true,
  ): FiveAgentLabel | undefined =>
    pick(
      [...not, "delegate"],
      candidates.filter((label) => records[label].deliveryMode !== "checkpoint"),
    ) ?? (orDelegate && open("delegate") && !not.includes("delegate") ? "delegate" : undefined);

  for (const fault of chosen) {
    mark = invariants.length;
    try {
      switch (fault) {
        case "replay-send": {
          const sender = pickSender([]);
          const to = sender && pick([sender, "delegate"]);
          if (!sender || !to) {
            skipped(fault, "no open sender and recipient pair left");
            break;
          }
          // The same tool call twice, as a retried turn would: the same key, the same content.
          const input = { to: [id(to)], body: "status: still working", idempotencyKey: key(callers[sender]) };
          const first = await service.send(callers[sender], input);
          const replay = await service.send(callers[sender], input);
          const page = await service.messages(scope.scopeId, { limit: 200 });
          const copies = page.items.filter((m) => m.envelope.idempotencyKey === input.idempotencyKey).length;
          check("a replayed send admits nothing new", replay.replayed && replay.messageId === first.messageId);
          check("one message per idempotency key", copies === 1, `${copies} copies`);
          let conflict: string | undefined;
          try {
            await service.send(callers[sender], { ...input, body: "different words, same key" });
          } catch (error) {
            conflict = codeOf(error);
          }
          check("a reused key with other content is refused", conflict === "PEER_IDEMPOTENCY_CONFLICT", conflict);
          applied(fault, `replayed=${replay.replayed}`);
          break;
        }
        case "kill-sender-after-admission": {
          // planner-a only: the agents later cases need (planner-b, scribe) stay open.
          const sender = pick([], ["planner-a"]);
          const to = sender && pick([sender, "delegate"]);
          if (!sender || !to) {
            skipped(fault, "planner-a is closed, or no recipient is left");
            break;
          }
          const sent = await send(sender, [to], `last words from ${sender}`);
          await service.close({ scopeId: scope.scopeId, participantId: id(sender), reason: "step-failed" });
          closed.add(sender);
          const after = await service.message(scope.scopeId, sent.messageId);
          check(
            "a message admitted before its sender died still waits for its recipient",
            after?.deliveries[id(to)]?.state === "pending",
          );
          let refused: string | undefined;
          try {
            await send(sender, [to], "from beyond");
          } catch (error) {
            refused = codeOf(error);
          }
          check("a closed sender cannot send", refused === "PEER_CLOSED" || refused === "PEER_NOT_FOUND", refused);
          applied(fault, `${sender} closed after admission`);
          break;
        }
        case "kill-recipient-at-claim": {
          const recipient = pick(["scribe", "delegate"]);
          const sender = recipient && pickSender([recipient]);
          if (!recipient || !sender || !tools(recipient)) {
            skipped(fault, "no open tools recipient with a sender left");
            break;
          }
          const sent = await send(sender, [recipient], "are you there?");
          const batch = await service.claim(callers[recipient], { via: "tools" });
          // The session dies holding the claim; the step's retry is the next generation.
          const next = await service.advanceGeneration({
            scopeId: scope.scopeId,
            participantId: id(recipient),
            attempt: { stepRunId: `step-${recipient}-${records[recipient].generation + 1}` },
            deliveryMode: "tools",
          });
          records[recipient] = next;
          callers[recipient] = { ...callers[recipient], generation: next.generation };
          let stale: string | undefined;
          try {
            if (batch.claimId)
              await service.confirm({ ...callers[recipient], generation: next.generation - 1 }, batch.claimId);
          } catch (error) {
            stale = codeOf(error);
          }
          check("the dead generation cannot confirm its claim", stale !== undefined, stale);
          const again = await receive(recipient);
          const redelivered = again.find((m) => m.messageId === sent.messageId);
          check("the new generation receives it, marked as a possible duplicate", redelivered?.redelivery === true);
          applied(fault, `${recipient} replaced at generation ${next.generation}`);
          break;
        }
        case "replace-session-with-shim": {
          if (!open("scribe")) {
            skipped(fault, "the scribe is closed");
            break;
          }
          const next = await service.advanceGeneration({
            scopeId: scope.scopeId,
            participantId: id("scribe"),
            attempt: { stepRunId: `step-scribe-${records.scribe.generation + 1}`, sessionId: "acp-with-peers-mcp" },
            deliveryMode: "tools",
          });
          records.scribe = next;
          callers.scribe = { ...callers.scribe, generation: next.generation };
          const sender = pickSender(["scribe"]);
          if (!sender) {
            skipped(fault, "no open sender for the replaced scribe");
            break;
          }
          const sent = await send(sender, ["scribe"], "the shim reaches your inbox now");
          const got = await receive("scribe", "tools");
          check(
            "a checkpoint-only agent replaced by a shim session reads with tools",
            next.deliveryMode === "tools" && got.some((m) => m.messageId === sent.messageId),
          );
          applied(fault, `scribe generation ${next.generation} reads through the shim`);
          break;
        }
        case "revoke-mid-delivery": {
          // ssh-worker only, for the same reason as kill-sender's planner-a.
          const recipient = pick([], ["ssh-worker"]);
          const sender = recipient && pickSender([recipient]);
          if (!recipient || !sender) {
            skipped(fault, "ssh-worker is closed, or no sender is left");
            break;
          }
          const sent = await send(sender, [recipient], "this one will not arrive");
          if (tools(recipient)) await service.claim(callers[recipient], { via: "tools" });
          await service.close({ scopeId: scope.scopeId, participantId: id(recipient), reason: "revoked" });
          closed.add(recipient);
          const after = await service.message(scope.scopeId, sent.messageId);
          const delivery = after?.deliveries[id(recipient)];
          check(
            "revoking peers.use mid-delivery makes it undeliverable, by revocation",
            delivery?.state === "undeliverable" && delivery.undeliverableReason === "revoked",
            delivery?.state,
          );
          applied(fault, `${recipient} revoked`);
          break;
        }
        case "expire": {
          const sender = pickSender(["delegate"], FIVE_AGENT_LABELS, false);
          if (!sender || !open("delegate")) {
            skipped(fault, "no open sender, or the delegate is closed");
            break;
          }
          const sent = await send(sender, ["delegate"], "read this within the hour");
          options.advance(limits.ttlMs + 1_000);
          await options.sweep?.(scope.scopeId);
          const after = await service.message(scope.scopeId, sent.messageId);
          check(
            "an unread message expires at its time to live",
            after?.deliveries[id("delegate")]?.state === "expired",
          );
          applied(fault, `advanced ${limits.ttlMs + 1_000} ms`);
          break;
        }
        case "cancel-during-delivery": {
          // The first recipient takes it with tools before the cancel, so it is picked from those.
          const first = pick(["delegate"], FIVE_AGENT_LABELS.filter(tools));
          const sender = first && pickSender([first]);
          const second = first && sender && pick([sender, first]);
          if (!sender || !first || !second) {
            skipped(fault, "not enough open participants");
            break;
          }
          const sent = await send(sender, [first, second], "never mind");
          await receive(first);
          await service.cancel(scope.scopeId, sent.messageId, { kind: "operator", principalId: "operator" });
          const after = await service.message(scope.scopeId, sent.messageId);
          check(
            "cancel during delivery leaves the received one received and cancels the rest",
            after?.deliveries[id(first)]?.state === "received" && after.deliveries[id(second)]?.state === "cancelled",
          );
          let again: string | undefined;
          try {
            await service.cancel(scope.scopeId, sent.messageId, { kind: "operator", principalId: "operator" });
          } catch (error) {
            again = codeOf(error);
          }
          check("cancelling what is past receipt is refused with PEER_STATE", again === "PEER_STATE", again);
          applied(fault, `${first} had it; ${second} cancelled`);
          break;
        }
        case "fill-mailbox": {
          const recipient = pick(["planner-a", "planner-b", "delegate"]);
          const sender = recipient && pickSender([recipient]);
          if (!recipient || !sender) {
            skipped(fault, "no open pair left");
            break;
          }
          let sent = 0;
          let refusal: unknown;
          for (let i = 0; i <= limits.mailboxDepth + 1; i++) {
            if (i > 0 && i % Math.max(1, limits.sendsPerMinute - 1) === 0) options.advance(61_000);
            try {
              await send(sender, [recipient], `filler ${i}`);
              sent++;
            } catch (error) {
              refusal = error;
              break;
            }
          }
          const limit =
            refusal instanceof OrreryError ? (refusal.details as { limit?: string } | undefined)?.limit : undefined;
          check(
            "a full mailbox refuses with the limit named",
            codeOf(refusal) === "PEER_LIMIT" && limit === "mailboxDepth",
            `${codeOf(refusal)} ${limit}`,
          );
          // Empty it again, and let the sender's rate window pass, so the faults after this one run.
          await drain(recipient);
          options.advance(61_000);
          applied(fault, `${sent} sent before ${limit ?? "no"} limit`);
          break;
        }
        case "steer": {
          const sender = pickSender(["planner-b"]);
          if (!open("planner-b") || !sender) {
            skipped(fault, "planner-b, which accepts steering, is closed");
            break;
          }
          const sent = await send(sender, ["planner-b"], "stop and use port 9090", {
            intent: "steer",
            priority: "high",
          });
          const got = await receive("planner-b", "steer");
          const after = await service.message(scope.scopeId, sent.messageId);
          check(
            "a steer message to an opted-in node is received into the running turn",
            got.some((m) => m.messageId === sent.messageId && m.intent === "steer") &&
              after?.deliveries[id("planner-b")]?.receivedVia === "steer",
          );
          applied(fault, `steer from ${sender}`);
          break;
        }
        case "restart-daemon": {
          if (!options.restart) {
            skipped(fault, "this service is not durable: pass `restart` over a journal (A4) to kill the daemon");
            break;
          }
          const before = (await service.messages(scope.scopeId, { limit: 200 })).items.length;
          service = await options.restart();
          const after = (await service.messages(scope.scopeId, { limit: 200 })).items.length;
          check("a restart keeps every admitted message", before === after, `${before} then ${after}`);
          applied(fault, "the service was rebuilt over its journal");
          break;
        }
        case "drop-tunnel": {
          if (!options.dropTunnel) {
            skipped(fault, "needs the delegation bridge (B6)");
            break;
          }
          const sender = open("delegate")
            ? pickSender(["delegate"], ["planner-b", "scribe", "planner-a"], false)
            : undefined;
          const sent = sender ? await send(sender, ["delegate"], "Across the bridge: the API is on 8080.") : undefined;
          const tunnel = await options.dropTunnel();
          if (!tunnel || !sent) {
            applied(fault, "the tunnel to the second daemon was dropped");
            break;
          }
          const state = async () => (await service.message(scope.scopeId, sent.messageId))?.deliveries[id("delegate")];
          await tunnel.forward();
          const down = await state();
          check(
            "a dropped tunnel holds a delivery to the delegate pending, and nothing crosses",
            down?.state === "pending" && (await tunnel.copies(sent.messageId)) === 0,
            `${down?.state}`,
          );
          await tunnel.restore();
          await tunnel.forward();
          await tunnel.forward();
          const up = await state();
          const copies = await tunnel.copies(sent.messageId);
          check(
            "once the tunnel is back the message crosses exactly once",
            (up?.state === "received" || up?.state === "acknowledged") && copies === 1,
            `${up?.state}, ${copies} copies`,
          );
          applied(fault, `dropped and restored; ${sender} to delegate crossed ${copies} time(s)`);
          break;
        }
      }
    } catch (error) {
      // A fault the driver staged must not be refused by anything it did not expect.
      check(`${fault} ran without an unexpected refusal`, false, `${codeOf(error) ?? "error"}: ${String(error)}`);
      faults.push({
        fault,
        required: true,
        result: "failed",
        applied: false,
        outcome: `refused: ${codeOf(error) ?? String(error)}`,
      });
    }
  }
  // A required case `faults` left out is not covered by this run, and says so.
  for (const fault of FIVE_AGENT_FAULTS)
    if (!chosen.includes(fault)) skipped(fault, "not selected for this run (`faults`)");

  /* ---------- drain, then what the run left ---------- */

  for (const label of FIVE_AGENT_LABELS)
    if (open(label))
      try {
        await drain(label);
      } catch (error) {
        // A service that lost a participant (a restart that kept nothing) cannot be drained.
        check(`${label} can be drained after the faults`, false, `${codeOf(error) ?? "error"}: ${String(error)}`);
      }
  const all = [];
  let cursor: string | undefined;
  do {
    const page = await service.messages(scope.scopeId, { limit: 200, ...(cursor ? { cursor } : {}) });
    all.push(...page.items);
    cursor = page.nextCursor;
  } while (cursor);
  const states: Partial<Record<PeerDeliveryState, number>> = {};
  let deliveries = 0;
  for (const message of all)
    for (const delivery of Object.values(message.deliveries)) {
      deliveries++;
      states[delivery.state] = (states[delivery.state] ?? 0) + 1;
    }
  const unsettled = (states.pending ?? 0) + (states.claimed ?? 0);
  check("after the drain nothing is left pending or claimed", unsettled === 0, `${unsettled} unsettled`);
  const snapshots = await service.participants(scope.scopeId);
  check("five participants, one scope", snapshots.length === 5, `${snapshots.length}`);

  const broken = invariants.some((invariant) => !invariant.held) || faults.some((f) => f.result === "failed");
  const missing = faults.filter((f) => f.result === "skipped").map((f) => f.fault);
  return {
    kind: "orrery.peer-five-agents.evidence",
    version: 2,
    level: options.level ?? "synthetic",
    seed: options.seed,
    scopeId: scope.scopeId,
    size: { agents: 5, messages: all.length, deliveries, faults: faults.filter((f) => f.applied).length },
    participants: FIVE_AGENT_LABELS.map((label) => {
      const snapshot = snapshots.find((s) => s.participant.participantId === id(label));
      if (!snapshot) return { label, generation: 0, state: "missing", deliveryMode: "unknown", bridged: false };
      return {
        label,
        generation: snapshot.participant.generation,
        state: snapshot.participant.state,
        deliveryMode: snapshot.participant.deliveryMode,
        bridged: snapshot.participant.bridged !== undefined,
      };
    }),
    faults,
    states,
    invariants,
    status: broken ? "failed" : missing.length ? "incomplete" : "passed",
    missing,
  };
}

/** Write evidence as the JSON file C6's report reads (version 2: runs carry `level`, `status` and per-case results). */
export async function writeFiveAgentEvidence(path: string, runs: readonly FiveAgentsEvidence[]): Promise<void> {
  const all = (level: FiveAgentsLevel) => runs.length > 0 && runs.every((run) => run.level === level);
  const document = {
    kind: "orrery.peer-five-agents.report-input",
    version: 2,
    note: all("native")
      ? "Native run: a real daemon and real agent processes against a scripted stand-in model, not a real model's behaviour. Test size only; these figures make no latency promise."
      : `${
          all("durable")
            ? "Durable proof against a journal-backed PeerService and the delegation bridge"
            : "Synthetic proof against a PeerService"
        }, not a native five-agent qualification. Test size only; these figures make no latency promise.`,
    runs,
  };
  await writeFile(path, `${JSON.stringify(document, null, 2)}\n`, "utf8");
}
