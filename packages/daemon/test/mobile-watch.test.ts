/**
 * The device's feed, renewal and rate limits (#472, protocol 2.122): `mobile.watch` and the
 * `mobile.invalidated` notifications it starts, `mobile.renew`, and `MOBILE_RATE_LIMITED`.
 *
 * What is held here: a watch answered before a snapshot misses no change after it; invalidations
 * for one collection and run are coalesced to one per window; a device revoked while a change is
 * being authorized gets nothing and loses the feed; a run outside the device's scope never
 * produces an invalidation, and a flood of such runs changes nothing a run-scoped device can
 * observe, overflow included; an enrollment holds one socket; each bucket refuses past its size and
 * refills; and a credential renews only against the enrolled key, once per nonce.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sign } from "node:crypto";
import WebSocket from "ws";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { OrreryEvent } from "@orrery/core";
import {
  DEVICE_CREDENTIAL_TTL_DAYS,
  MOBILE_ARTIFACT_READS_PER_MINUTE,
  MOBILE_CLOSE_CODES,
  MOBILE_ERROR_MESSAGES,
  MOBILE_ERROR_RETRYABLE,
  MOBILE_READS_PER_MINUTE,
  MOBILE_RENEWALS_PER_MINUTE,
  PROTOCOL_VERSION,
  mobileRenewProofMessage,
  pairingDeliveryProofMessage,
  parseMobileInvalidated,
  type MobileInvalidatedParams,
  type MobileRenewResult,
  type MobileRunsPacket,
  type MobileSessionPacket,
  type NotificationMessage,
} from "@orrery/protocol";
import {
  MOBILE_WATCH_MAX_KEYS,
  MOBILE_WATCH_MAX_PENDING,
  MobileFacade,
  MobileRateLimiter,
  MobileWatch,
  invalidationsFor,
  mobileError,
  type MobileProjectionSource,
  type MobileReadAuthority,
  type MobileViewer,
} from "@orrery/daemon";
import { DeviceRegistry, type Principal, type ResourceScope } from "../src/auth/index.js";
import { testPhone, type TestPhone } from "./device-fixture.js";
import { harness, type Harness } from "./security-harness.js";

const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const ALL: ResourceScope = { workflows: "*", runs: "all" };
const OWNED: ResourceScope = { workflows: "*", runs: "owned" };
const INTERVAL = 80;

interface Reply {
  ok: boolean;
  result?: unknown;
  error?: { code: string; message: string; details?: unknown };
}

function expectFixedError(reply: Reply, code: keyof typeof MOBILE_ERROR_RETRYABLE): void {
  expect(reply.ok).toBe(false);
  expect(reply.error).toEqual({
    code,
    message: MOBILE_ERROR_MESSAGES[code],
    ...(code.startsWith("AUTH_") ? {} : { details: { retryable: MOBILE_ERROR_RETRYABLE[code] } }),
  });
}

// ------------------------------------------------------------------ the feed, alone

const viewer = (overrides: Partial<MobileViewer> = {}): MobileViewer => ({
  principal: {
    id: "alice",
    credentialId: "cred-1",
    scope: OWNED,
    device: { enrollmentId: "enrollment-1", audience: "mobile" },
  } as unknown as Principal,
  enrollmentId: "enrollment-1",
  policyRevision: "policy-1",
  credentialExpiresAt: "2027-01-01T00:00:00.000Z",
  ...overrides,
});

const stepEvent = (runId: string, seq: number, type = "step.started"): OrreryEvent =>
  ({ type, runId, seq, at: "2026-01-01T00:00:00.000Z", payload: { stepRunId: `${runId}-step` } }) as OrreryEvent;

function feed(
  opts: {
    allows?: (principal: Principal, method: string, params: Record<string, unknown>) => Promise<boolean>;
    current?: () => MobileViewer;
  } = {},
) {
  const listeners = new Set<(event: OrreryEvent) => void>();
  const sent: MobileInvalidatedParams[] = [];
  const ended: string[] = [];
  let now = viewer();
  const watch = new MobileWatch({
    source: {
      subscribe: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    authority: { current: () => (opts.current ? opts.current() : now) } satisfies MobileReadAuthority,
    allows: opts.allows ?? (async (_p, _m, params) => params.runId !== "hidden"),
    send: (message: NotificationMessage) => {
      expect(message.method).toBe("mobile.invalidated");
      // Every frame is one the contract's own decoder accepts unchanged.
      expect(parseMobileInvalidated(message.params)).toEqual({ ok: true, value: message.params });
      sent.push(message.params as MobileInvalidatedParams);
    },
    onEnded: (reason) => ended.push(reason),
    intervalMs: 1000,
  });
  watch.start(now);
  return {
    watch,
    sent,
    ended,
    listeners,
    emit: (event: OrreryEvent) => {
      for (const listener of [...listeners]) listener(event);
    },
    become: (next: MobileViewer) => (now = next),
  };
}

describe("the mobile.invalidated feed", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("says what each run notification invalidates, and nothing for agent output", () => {
    const of = (method: string, params: Record<string, unknown> = {}) =>
      invalidationsFor({ method, params } as never).map((i) => `${i.collection}:${i.reason}`);
    expect(of("run.changed")).toEqual(["runs:changed", "attention:changed"]);
    expect(of("step.changed")).toEqual(["runs:changed"]);
    expect(of("input.opened")).toEqual(["attention:changed"]);
    expect(of("input.answered")).toEqual(["attention:changed"]);
    expect(of("input.invalidated")).toEqual(["attention:live-expired"]);
    expect(of("event.appended", { event: { type: "artifact.created" } })).toEqual(["runs:changed"]);
    expect(of("event.appended", { event: { type: "step.started" } })).toEqual([]);
    expect(of("agent.update")).toEqual([]);
    expect(of("config.changed")).toEqual([]);
  });

  it("sends the first invalidation at once and folds the rest of the window into one", async () => {
    const f = feed();
    for (let seq = 1; seq <= 6; seq++) f.emit(stepEvent("run-a", seq));
    f.emit(stepEvent("run-b", 3));
    await f.watch.settled();
    // One per run so far: the first of each, whatever followed inside the window.
    expect(f.sent).toEqual([
      { collection: "runs", runId: "run-a", seq: 1, reason: "changed" },
      { collection: "runs", runId: "run-b", seq: 3, reason: "changed" },
    ]);
    vi.advanceTimersByTime(999);
    await f.watch.settled();
    expect(f.sent).toHaveLength(2);
    vi.advanceTimersByTime(1);
    await f.watch.settled();
    // The window closed: one more for run-a, at the highest position seen. Nothing for run-b.
    expect(f.sent.slice(2)).toEqual([{ collection: "runs", runId: "run-a", seq: 6, reason: "changed" }]);
    // That one opened a window of its own, so a change right after it waits again.
    f.emit(stepEvent("run-a", 7));
    await f.watch.settled();
    expect(f.sent).toHaveLength(3);
    vi.advanceTimersByTime(1000);
    await f.watch.settled();
    expect(f.sent[3]).toEqual({ collection: "runs", runId: "run-a", seq: 7, reason: "changed" });
    // A quiet run starts fresh: its next change goes at once.
    vi.advanceTimersByTime(5000);
    f.emit(stepEvent("run-a", 8));
    await f.watch.settled();
    expect(f.sent[4]).toEqual({ collection: "runs", runId: "run-a", seq: 8, reason: "changed" });
    // Never more than one per collection and run per window, over the whole exchange.
    expect(f.sent.filter((i) => i.runId === "run-b")).toHaveLength(1);
    f.watch.stop();
  });

  it("invalidates runs and attention separately when a run's status moves", async () => {
    const f = feed();
    f.emit({
      ...stepEvent("run-a", 4, "run.failed"),
      payload: { error: { code: "X", message: "secret words" } },
    } as never);
    await f.watch.settled();
    expect(f.sent).toEqual([
      { collection: "runs", runId: "run-a", seq: 4, reason: "changed" },
      { collection: "attention", runId: "run-a", seq: 4, reason: "changed" },
    ]);
    expect(JSON.stringify(f.sent)).not.toContain("secret");
    f.watch.stop();
  });

  it("never produces an invalidation, a window or a timer for a run outside the scope", async () => {
    const asked: string[] = [];
    const f = feed({
      allows: async (_p, method, params) => {
        asked.push(`${method}:${String(params.runId)}`);
        return params.runId !== "hidden";
      },
    });
    for (let seq = 1; seq <= 5; seq++) f.emit(stepEvent("hidden", seq));
    f.emit({ ...stepEvent("hidden", 6, "run.failed"), payload: { error: { code: "X", message: "m" } } } as never);
    await f.watch.settled();
    // Folded before the check: the one in flight, the rest of `runs` as one, and `attention`.
    expect(asked).toEqual(["step.changed:hidden", "run.changed:hidden", "run.changed:hidden"]);
    expect(f.sent).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
    vi.advanceTimersByTime(5000);
    await f.watch.settled();
    expect(f.sent).toEqual([]);
    // A visible run beside it is unaffected, and the hidden run's id is in no frame.
    f.emit(stepEvent("run-a", 1));
    await f.watch.settled();
    expect(f.sent).toEqual([{ collection: "runs", runId: "run-a", seq: 1, reason: "changed" }]);
    expect(JSON.stringify(f.sent)).not.toContain("hidden");
    f.watch.stop();
  });

  it("drops a held invalidation when the run left the scope before its window closed", async () => {
    let visible = true;
    const f = feed({ allows: async () => visible });
    f.emit(stepEvent("run-a", 1));
    f.emit(stepEvent("run-a", 2));
    await f.watch.settled();
    visible = false;
    vi.advanceTimersByTime(1000);
    await f.watch.settled();
    expect(f.sent).toEqual([{ collection: "runs", runId: "run-a", seq: 1, reason: "changed" }]);
    f.watch.stop();
  });

  it("closes the feed, and sends nothing, when the device is revoked during the check's await", async () => {
    let release!: (allowed: boolean) => void;
    let revoked = false;
    const f = feed({
      allows: () => new Promise<boolean>((resolve) => (release = resolve)),
      current: () => {
        if (revoked) throw mobileError("AUTH_FORBIDDEN");
        return held;
      },
    });
    const held = viewer();
    f.emit(stepEvent("run-a", 1));
    await Promise.resolve();
    await Promise.resolve();
    expect(release).toBeTypeOf("function");
    // Revoked while the Authorizer is still deciding. The answer, when it comes, is "allowed".
    revoked = true;
    release(true);
    await f.watch.settled();
    expect(f.sent).toEqual([]);
    expect(f.ended).toEqual(["forbidden"]);
    // The feed is detached: nothing later is heard, and nothing is left to fire.
    expect(f.listeners.size).toBe(0);
    expect(vi.getTimerCount()).toBe(0);
    f.emit(stepEvent("run-a", 2));
    await f.watch.settled();
    expect(f.sent).toEqual([]);
    expect(f.ended).toHaveLength(1);
  });

  it("closes an idle feed on the socket's revalidation, and one held open across a revocation", async () => {
    let revoked = false;
    const held = viewer();
    const f = feed({
      current: () => {
        if (revoked) throw mobileError("AUTH_FORBIDDEN");
        return held;
      },
    });
    f.emit(stepEvent("run-a", 1));
    f.emit(stepEvent("run-a", 2));
    await f.watch.settled();
    expect(f.sent).toHaveLength(1);
    f.watch.check();
    expect(f.ended).toEqual([]);
    revoked = true;
    // The held invalidation is never sent once the device is gone.
    vi.advanceTimersByTime(1000);
    await f.watch.settled();
    expect(f.sent).toHaveLength(1);
    expect(f.ended).toEqual(["forbidden"]);
    f.watch.check();
    expect(f.ended).toHaveLength(1);
  });

  it("tells a device whose scope or policy moved to reread its session, and drops what the old scope decided", async () => {
    let release!: (allowed: boolean) => void;
    const f = feed({ allows: () => new Promise<boolean>((resolve) => (release = resolve)) });
    f.emit(stepEvent("run-a", 1));
    await Promise.resolve();
    await Promise.resolve();
    f.become(viewer({ policyRevision: "policy-2" }));
    release(true);
    await f.watch.settled();
    expect(f.sent).toEqual([{ collection: "session", reason: "policy" }]);
    expect(f.ended).toEqual([]);
    // The feed goes on under the new authority.
    f.emit(stepEvent("run-a", 2));
    await Promise.resolve();
    await Promise.resolve();
    release(true);
    await f.watch.settled();
    expect(f.sent[1]).toEqual({ collection: "runs", runId: "run-a", seq: 2, reason: "changed" });
    f.watch.stop();
  });

  it("ends as failed, not forbidden, when a change cannot be decided", async () => {
    const f = feed({ allows: () => Promise.reject(new Error("store went away: /srv/secret")) });
    f.emit(stepEvent("run-a", 1));
    await f.watch.settled();
    expect(f.sent).toEqual([]);
    expect(f.ended).toEqual(["failed"]);
  });

  it("folds runs past the tracking bound into one invalidation of the collection", async () => {
    const f = feed();
    // In bursts the pending set holds, so this is the tracking bound and not the pending one.
    for (let i = 0; i < MOBILE_WATCH_MAX_KEYS + 40; i++) {
      f.emit(stepEvent(`run-${i}`, 1));
      if (i % 100 === 99) await f.watch.settled();
    }
    await f.watch.settled();
    expect(f.sent.filter((i) => i.runId !== undefined)).toHaveLength(MOBILE_WATCH_MAX_KEYS);
    expect(f.sent.filter((i) => i.runId === undefined)).toEqual([{ collection: "runs", reason: "changed" }]);
    vi.advanceTimersByTime(1000);
    await f.watch.settled();
    // The forty that overflowed were one frame, then one more when its window closed.
    expect(f.sent.filter((i) => i.runId === undefined)).toHaveLength(2);
    f.watch.stop();
    expect(vi.getTimerCount()).toBe(0);
  });

  /** A feed whose Authorizer never answers until told to: every check it was asked, in order. */
  function stalled() {
    const checks: { runId: string; resolve: (allowed: boolean) => void }[] = [];
    const f = feed({
      allows: (_p, _m, params) =>
        new Promise<boolean>((resolve) => checks.push({ runId: String(params.runId), resolve })),
    });
    return { ...f, checks };
  }

  it("bounds the unchecked intake under a stalled check, and drops past it with no frame at all", async () => {
    const f = stalled();
    // A synthetic burst: far more events, over far more runs, than the intake holds.
    const RUNS = MOBILE_WATCH_MAX_PENDING * 8;
    for (let round = 0; round < 5; round++)
      for (let i = 0; i < RUNS; i++) f.emit(stepEvent(`run-${i}`, round * RUNS + i + 1));
    await Promise.resolve();
    // One check in flight, the intake full, and the rest dropped and counted, not owed.
    expect(f.checks).toHaveLength(1);
    expect(f.watch.backlog).toBe(MOBILE_WATCH_MAX_PENDING);
    expect(f.watch.unheard).toBeGreaterThan(0);
    expect(f.sent).toEqual([]);
    // The check in flight finishes: its run is announced, and nothing coarse follows it. No
    // `session` resync is owed for what was never checked.
    f.checks[0]!.resolve(true);
    await vi.waitFor(() => expect(f.checks).toHaveLength(2));
    expect(f.sent).toEqual([{ collection: "runs", runId: "run-0", seq: 1, reason: "changed" }]);
    expect(f.watch.backlog).toBe(MOBILE_WATCH_MAX_PENDING - 1);
    expect(f.ended).toEqual([]);
    f.watch.stop();
    expect(f.watch.backlog).toBe(0);
    // A burst under the bound is folded per run: one check per run, highest seq.
    const g = stalled();
    for (let seq = 1; seq <= 50; seq++) for (const runId of ["run-a", "run-b", "run-c"]) g.emit(stepEvent(runId, seq));
    // run-a's first change is in flight; the other 149 events are three entries.
    expect(g.watch.backlog).toBe(3);
    g.checks[0]!.resolve(true);
    for (let i = 1; i < 4; i++) {
      await vi.waitFor(() => expect(g.checks).toHaveLength(i + 1));
      g.checks[i]!.resolve(true);
    }
    await g.watch.settled();
    expect(g.checks.map((c) => c.runId)).toEqual(["run-a", "run-b", "run-c", "run-a"]);
    // run-a's later changes wait for its window, as any fold does.
    expect(g.sent).toEqual([
      { collection: "runs", runId: "run-a", seq: 1, reason: "changed" },
      { collection: "runs", runId: "run-b", seq: 50, reason: "changed" },
      { collection: "runs", runId: "run-c", seq: 50, reason: "changed" },
    ]);
    g.watch.stop();
  });

  it("discards pending work on close, and sends nothing when the stalled check returns", async () => {
    const f = stalled();
    for (let i = 0; i < 100; i++) f.emit(stepEvent(`run-${i}`, i + 1));
    await Promise.resolve();
    expect(f.checks).toHaveLength(1);
    expect(f.watch.backlog).toBe(99);
    f.watch.stop();
    expect(f.watch.backlog).toBe(0);
    expect(f.listeners.size).toBe(0);
    f.checks[0]!.resolve(true);
    await f.watch.settled();
    expect(f.sent).toEqual([]);
    expect(f.checks).toHaveLength(1);
    expect(vi.getTimerCount()).toBe(0);
    expect(f.ended).toEqual([]);
  });

  /**
   * The #2104 boundary, as a synthetic fixture: a run-scoped device that may read `mine-*` runs
   * and nothing else, run through one fixed script twice, once alone and once with a flood of
   * runs it may not read pushed through every phase. What the device can observe (each frame,
   * in order, whether and why the feed ended, and the timers it holds) must be the same.
   */
  it("shows a run-scoped device the same frames and lifecycle with or without a flood it cannot read", async () => {
    const RUN_SCOPED: ResourceScope = { workflows: ["wf-mine"], runs: "owned" };
    const FLOOD = MOBILE_WATCH_MAX_PENDING * 4;

    async function script(flooded: boolean) {
      const asked: string[] = [];
      // A check for a run the device may read can be held open, to stall the feed behind it.
      let gate: Promise<void> | undefined;
      let open!: () => void;
      const f = feed({
        allows: async (principal, _method, params) => {
          const runId = String(params.runId);
          asked.push(runId);
          expect(principal.scope).toEqual(RUN_SCOPED);
          if (!runId.startsWith("mine-")) return false;
          if (gate) await gate;
          return true;
        },
      });
      const scoped = viewer({ principal: { ...viewer().principal, scope: RUN_SCOPED } });
      f.become(scoped);
      // The authority the feed started under had the default scope: reconcile before the script.
      f.watch.check();
      f.sent.length = 0;

      let floodSeq = 0;
      const flood = () => {
        if (!flooded) return;
        for (let i = 0; i < FLOOD; i++) {
          floodSeq += 1;
          f.emit(stepEvent(`other-${i}`, floodSeq));
          if (i % 7 === 0)
            f.emit({
              ...stepEvent(`other-${i}`, floodSeq, "run.failed"),
              payload: { error: { code: "X", message: "m" } },
            } as never);
        }
      };
      const log: unknown[] = [];
      const look = async (phase: string) => {
        await f.watch.settled();
        log.push({ phase, sent: [...f.sent], ended: [...f.ended], timers: vi.getTimerCount() });
      };

      // 1. A visible change, then a burst past the intake bound, all in one turn.
      f.emit(stepEvent("mine-1", 1));
      flood();
      await look("burst");
      // 2. More of the same run inside its window, and a second run, with floods between.
      f.emit(stepEvent("mine-1", 2));
      flood();
      await f.watch.settled();
      f.emit(stepEvent("mine-2", 1));
      flood();
      await look("window");
      // 3. The window closes and its follow-up waits for its recheck while the intake is full.
      vi.advanceTimersByTime(1000);
      flood();
      await look("closed");
      // 4. A visible check stalls, and the flood piles up behind it.
      gate = new Promise<void>((resolve) => (open = resolve));
      f.emit({ ...stepEvent("mine-3", 4, "run.failed"), payload: { error: { code: "X", message: "m" } } } as never);
      flood();
      flood();
      open();
      gate = undefined;
      await look("stalled");
      // 5. The device's policy moves while only unrelated runs are busy, then a visible change.
      f.become({ ...scoped, policyRevision: "policy-2" });
      flood();
      await look("policy-quiet");
      vi.advanceTimersByTime(1000);
      f.emit(stepEvent("mine-1", 9));
      await look("policy");
      // 6. Revalidation, more flooding, then every window runs out.
      f.watch.check();
      flood();
      vi.advanceTimersByTime(5000);
      await look("idle");
      f.watch.stop();
      log.push({ phase: "stopped", timers: vi.getTimerCount(), listeners: f.listeners.size, backlog: f.watch.backlog });
      return { log, asked, unheard: f.watch.unheard, sent: f.sent };
    }

    const alone = await script(false);
    const busy = await script(true);
    // The flood was real: many times the intake put to the check, and more dropped past its bound.
    expect(busy.asked.filter((r) => r.startsWith("other-")).length).toBeGreaterThan(MOBILE_WATCH_MAX_PENDING * 4);
    expect(busy.unheard).toBeGreaterThan(0);
    expect(alone.unheard).toBe(0);
    // And the device cannot tell: the same frames, at the same points, and the same lifecycle.
    expect(busy.log).toEqual(alone.log);
    expect(JSON.stringify(busy.sent)).not.toMatch(/other-|overflow/);
    // The script did exercise the feed: first frames, a folded follow-up, attention, a resync.
    expect(alone.sent).toEqual([
      { collection: "runs", runId: "mine-1", seq: 1, reason: "changed" },
      { collection: "runs", runId: "mine-2", seq: 1, reason: "changed" },
      { collection: "runs", runId: "mine-1", seq: 2, reason: "changed" },
      { collection: "runs", runId: "mine-3", seq: 4, reason: "changed" },
      { collection: "attention", runId: "mine-3", seq: 4, reason: "changed" },
      { collection: "session", reason: "policy" },
    ]);
  });
});

// ------------------------------------------------------------------ the buckets, alone

describe("mobile rate limits", () => {
  it("holds a bucket to its size, refills it evenly over a minute and keeps enrollments apart", () => {
    let at = 1_000_000;
    const limiter = new MobileRateLimiter({ now: () => at });
    for (let i = 0; i < MOBILE_READS_PER_MINUTE; i++) expect(limiter.take("a", ["reads"])).toBe(true);
    expect(limiter.take("a", ["reads"])).toBe(false);
    expect(limiter.take("b", ["reads"])).toBe(true);
    // Half a second is one read at 120 a minute.
    at += 499;
    expect(limiter.take("a", ["reads"])).toBe(false);
    at += 1;
    expect(limiter.take("a", ["reads"])).toBe(true);
    expect(limiter.take("a", ["reads"])).toBe(false);
    // A full minute refills it, and no more than that.
    at += 600_000;
    for (let i = 0; i < MOBILE_READS_PER_MINUTE; i++) expect(limiter.take("a", ["reads"])).toBe(true);
    expect(limiter.take("a", ["reads"])).toBe(false);
    // A clock that goes back takes nothing away and gives nothing.
    at -= 120_000;
    expect(limiter.take("a", ["reads"])).toBe(false);
  });

  it("spends an artifact read from both buckets, or from neither", () => {
    const at = 5_000;
    const limiter = new MobileRateLimiter({ now: () => at });
    for (let i = 0; i < MOBILE_ARTIFACT_READS_PER_MINUTE; i++)
      expect(limiter.take("a", ["reads", "artifacts"])).toBe(true);
    // The artifact bucket is empty: refused, and no read was spent on the refusal.
    for (let i = 0; i < 50; i++) expect(limiter.take("a", ["reads", "artifacts"])).toBe(false);
    for (let i = 0; i < MOBILE_READS_PER_MINUTE - MOBILE_ARTIFACT_READS_PER_MINUTE; i++)
      expect(limiter.take("a", ["reads"])).toBe(true);
    expect(limiter.take("a", ["reads"])).toBe(false);
    for (let i = 0; i < MOBILE_RENEWALS_PER_MINUTE; i++) expect(limiter.take("a", ["renewals"])).toBe(true);
    expect(limiter.take("a", ["renewals"])).toBe(false);
  });

  it("refuses a read past the limit with the fixed error, before parameters and before any lookup", async () => {
    let at = Date.parse("2026-06-01T00:00:00Z");
    let lookups = 0;
    const source: MobileProjectionSource = {
      runs: {
        list: async () => (lookups++, []),
        head: async () => undefined,
        detail: async () => undefined,
      },
      attention: [],
      artifact: { run: async () => (lookups++, undefined), read: async () => undefined },
    };
    const facade = new MobileFacade({
      identity: { workspaceId: WORKSPACE, instanceId: "22222222-2222-4222-8222-222222222222" },
      protocol: PROTOCOL_VERSION,
      source,
      allowsRun: async () => true,
      now: () => new Date(at),
      watch: true,
    });
    const authorityOf = (enrollmentId: string): MobileReadAuthority => ({
      current: () => viewer({ enrollmentId }),
    });
    const one = authorityOf("enrollment-1");
    for (let i = 0; i < MOBILE_ARTIFACT_READS_PER_MINUTE; i++)
      await expect(facade.artifact({ runId: "r", artifactId: "a" }, one)).rejects.toMatchObject({
        code: "ARTIFACT_MISSING",
      });
    const before = lookups;
    const limited = await facade.artifact({ runId: "r", artifactId: "a" }, one).catch((e: unknown) => e);
    expect(limited).toMatchObject({
      code: "MOBILE_RATE_LIMITED",
      message: MOBILE_ERROR_MESSAGES.MOBILE_RATE_LIMITED,
      details: { retryable: true },
    });
    // Unparseable parameters get the same answer: the limit is decided first.
    await expect(facade.artifact({ nonsense: 1 }, one)).rejects.toMatchObject({ code: "MOBILE_RATE_LIMITED" });
    expect(lookups).toBe(before);
    // Other reads still have their allowance: 120 in all, the 20 artifact reads among them.
    for (let i = 0; i < MOBILE_READS_PER_MINUTE - MOBILE_ARTIFACT_READS_PER_MINUTE - 1; i++)
      await expect(facade.runs({}, one)).resolves.toMatchObject({ kind: "runs" });
    // `mobile.watch` is a read too, and the last one.
    expect(facade.watch({}, one).result).toEqual({ instanceId: "22222222-2222-4222-8222-222222222222" });
    await expect(facade.session({}, one)).rejects.toMatchObject({ code: "MOBILE_RATE_LIMITED" });
    expect(() => facade.watch({}, one)).toThrowError(MOBILE_ERROR_MESSAGES.MOBILE_RATE_LIMITED);
    // Another enrollment is not held to this one's use.
    await expect(facade.session({}, authorityOf("enrollment-2"))).resolves.toMatchObject({ kind: "session" });
    // A caller who may not read is refused as that, never as rate limited, and spends nothing.
    const gone: MobileReadAuthority = {
      current: () => {
        throw mobileError("AUTH_INVALID");
      },
    };
    await expect(facade.session({}, gone)).rejects.toMatchObject({ code: "AUTH_INVALID" });
    // Time gives it back.
    at += 60_000;
    await expect(facade.session({}, one)).resolves.toMatchObject({ kind: "session" });
    await expect(facade.artifact({ runId: "r", artifactId: "a" }, one)).rejects.toMatchObject({
      code: "ARTIFACT_MISSING",
    });
  });
});

// ------------------------------------------------------------------ over a real daemon

interface Device {
  token: string;
  enrollmentId: string;
  credentialId: string;
  phone: TestPhone;
}

interface Socket {
  ws: WebSocket;
  call(method: string, params?: unknown): Promise<Reply>;
  invalidations: MobileInvalidatedParams[];
  /** Every frame that is not a response. A device must only ever see `mobile.invalidated`. */
  pushed: { method: string }[];
  closed: Promise<{ code: number; reason: string }>;
  until(test: () => boolean, ms?: number): Promise<void>;
}

describe("over a daemon", () => {
  let dir: string;
  let h: Harness;
  let registry: DeviceRegistry;
  let enrolled = 0;
  const sockets: WebSocket[] = [];

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-mobile-watch-"));
    registry = new DeviceRegistry({ file: join(dir, "devices.json") });
    h = await harness({ revalidateMs: 25 }, undefined, ({ stores, reads }) => ({
      workspaceId: WORKSPACE,
      mobileIntervalMs: INTERVAL,
      devicesSource: { registry, pushFile: join(dir, "device-push.json") },
      operatorSources: {
        events: stores.events,
        leases: stores.leases,
        artifactRun: async (id) => (await stores.artifacts.get(id))?.producedBy.runId,
        artifact: (_runId, artifactId, maxBytes) => reads.artifactsGet({ artifactId, maxBytes }),
      },
    }));
  });
  afterEach(async () => {
    for (const ws of sockets.splice(0)) ws.close();
    await h.close();
    await rm(dir, { recursive: true, force: true });
  });

  async function enroll(scope: ResourceScope = ALL, principal = "owner", ttlMs = 600_000): Promise<Device> {
    const enrollmentId = `enrollment-${String(++enrolled).padStart(4, "0")}`;
    const phone = testPhone();
    const issued = await h.credentials.issue({
      principal,
      scope,
      device: { enrollmentId, audience: "mobile" },
      mobilePermissions: ["mobile.read"],
      ttlMs,
    });
    const at = new Date();
    await registry.transaction((draft) => {
      draft.devices.push({
        enrollmentId,
        principal,
        credentialId: issued.credential.id,
        deviceKey: phone.deviceKey,
        label: "phone",
        platform: "ios",
        appVersion: "1.0.0",
        scope,
        policy: { mode: "read-only" },
        policyRevision: "policy-0001",
        createdAt: at.toISOString(),
        lastSeenAt: at.toISOString(),
        expiresAt: new Date(at.getTime() + ttlMs).toISOString(),
      });
    });
    return { token: issued.token, enrollmentId, credentialId: issued.credential.id, phone };
  }

  async function connect(token: string): Promise<Socket> {
    const ws = new WebSocket(h.daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    sockets.push(ws);
    const responses: { id?: unknown }[] = [];
    const invalidations: MobileInvalidatedParams[] = [];
    const pushed: { method: string }[] = [];
    let waiters: (() => void)[] = [];
    const wake = () => {
      for (const waiter of waiters.splice(0)) waiter();
    };
    ws.on("message", (data: Buffer) => {
      const frame = JSON.parse(data.toString("utf8")) as {
        kind: string;
        id?: unknown;
        method: string;
        params: unknown;
      };
      if (frame.kind === "response") responses.push(frame);
      else {
        pushed.push(frame);
        if (frame.method === "mobile.invalidated") {
          expect(parseMobileInvalidated(frame.params)).toEqual({ ok: true, value: frame.params });
          invalidations.push(frame.params as MobileInvalidatedParams);
        }
      }
      wake();
    });
    const closed = new Promise<{ code: number; reason: string }>((resolve) =>
      ws.on("close", (code, reason) => {
        resolve({ code, reason: reason.toString() });
        wake();
      }),
    );
    await new Promise<void>((resolve, reject) => {
      ws.on("open", () => resolve());
      ws.on("error", reject);
    });
    let next = 1;
    const until = async (test: () => boolean, ms = 3000): Promise<void> => {
      const deadline = Date.now() + ms;
      while (!test()) {
        if (Date.now() > deadline) throw new Error("timed out waiting on the socket");
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, 20);
          waiters = [...waiters, () => (clearTimeout(timer), resolve())];
        });
      }
    };
    return {
      ws,
      invalidations,
      pushed,
      closed,
      until,
      call: async (method, params = {}) => {
        const id = next++;
        ws.send(JSON.stringify({ kind: "request", id, method, params }));
        await until(() => responses.some((r) => r.id === id));
        return responses.find((r) => r.id === id) as unknown as Reply;
      },
    };
  }

  const start = async (token: string): Promise<string> => {
    const reply = await h.rpc(token, "runs.start", { workflowId: "gated" });
    expect(reply.body).toMatchObject({ ok: true });
    return (reply.body.result as { runId: string }).runId;
  };
  const quiet = () => new Promise<void>((resolve) => setTimeout(resolve, INTERVAL * 3));

  it("answers a watch before the snapshot, so a change after it is always announced", async () => {
    const device = await enroll(OWNED, "alice");
    const socket = await connect(device.token);
    const session = (await socket.call("mobile.session")).result as MobileSessionPacket;
    expect(session.data.capabilities).toContain("watch");
    expect(session.data.protocol).toEqual(PROTOCOL_VERSION);

    // Watch first. The answer names this boot, the one every packet names.
    const watched = await socket.call("mobile.watch");
    expect(watched.result).toEqual({ instanceId: session.context.instanceId });
    // Snapshot second. Nothing has been announced: watching replays nothing.
    const snapshot = (await socket.call("mobile.runs")).result as MobileRunsPacket;
    expect(snapshot.data.items.map((r) => r.runId)).toEqual([h.runs.alice]);
    expect(socket.invalidations).toEqual([]);

    // A change after the watch was answered, whenever the snapshot was taken.
    const runId = await start(h.tokens.alice);
    await socket.until(() => socket.invalidations.some((i) => i.collection === "runs" && i.runId === runId));
    await socket.until(() => socket.invalidations.some((i) => i.collection === "attention" && i.runId === runId));
    await quiet();
    // The reread it asks for holds the run, at or past every position announced for it.
    const reread = (await socket.call("mobile.run", { runId })).result as MobileRunsPacket;
    const announced = socket.invalidations.filter((i) => i.runId === runId);
    for (const invalidation of announced) {
      expect(invalidation.seq).toBeGreaterThanOrEqual(0);
      expect(invalidation.seq).toBeLessThanOrEqual(reread.data.items[0]!.observedSeq);
      expect(Object.keys(invalidation).sort()).toEqual(["collection", "reason", "runId", "seq"]);
    }
    // Coalesced: a run's start is many events, and at most two frames per collection reached
    // the phone (the first, and one when its window closed).
    for (const collection of ["runs", "attention"])
      expect(announced.filter((i) => i.collection === collection).length).toBeLessThanOrEqual(2);
    // A device is pushed nothing but invalidations, and still may not subscribe.
    expect(socket.pushed.every((frame) => frame.method === "mobile.invalidated")).toBe(true);
    expectFixedError(await socket.call("subscribe", {}), "AUTH_FORBIDDEN");
    expectFixedError(await socket.call("subscribe", { runId }), "AUTH_FORBIDDEN");
    // A second watch on the connection answers the same and starts no second feed.
    expect((await socket.call("mobile.watch")).result).toEqual(watched.result);
    const count = socket.invalidations.length;
    const again = await start(h.tokens.alice);
    await socket.until(() => socket.invalidations.some((i) => i.runId === again));
    await quiet();
    expect(socket.invalidations.slice(count).filter((i) => i.collection === "runs").length).toBeLessThanOrEqual(2);
  });

  it("never announces a run outside the device's scope", async () => {
    const device = await enroll(OWNED, "alice");
    const socket = await connect(device.token);
    expect(await socket.call("mobile.watch")).toMatchObject({ ok: true });
    // Bob's run, and one nobody owns: both invisible to a device scoped to alice's own runs.
    const bobs = await start(h.tokens.bob);
    const legacy = (await h.orchestrator.startAndRun({ workflowId: "other" })).run.id;
    await h.rpc(h.tokens.bob, "runs.cancel", { runId: bobs });
    await quiet();
    expect(socket.pushed).toEqual([]);
    // Alice's own is announced, and nothing in any frame names the others.
    const mine = await start(h.tokens.alice);
    await socket.until(() => socket.invalidations.some((i) => i.runId === mine));
    await quiet();
    expect(new Set(socket.invalidations.map((i) => i.runId))).toEqual(new Set([mine]));
    const everything = JSON.stringify(socket.pushed);
    for (const hidden of [bobs, legacy, h.runs.bob, h.runs.legacy]) expect(everything).not.toContain(hidden);
    // A device that sees every run hears about bob's.
    const all = await connect((await enroll(ALL, "owner")).token);
    expect(await all.call("mobile.watch")).toMatchObject({ ok: true });
    const another = await start(h.tokens.bob);
    await all.until(() => all.invalidations.some((i) => i.runId === another));
  });

  it("serves a watch only on a socket, only to a device, and holds its parameters to the contract", async () => {
    const device = await enroll();
    expectFixedError((await h.rpc(device.token, "mobile.watch", {})).body, "PROTOCOL_MESSAGE");
    for (const token of [h.tokens.owner, h.tokens.alice, h.tokens.viewer]) {
      expectFixedError((await h.rpc(token, "mobile.watch", {})).body, "AUTH_FORBIDDEN");
      expectFixedError((await h.rpc(token, "mobile.renew", {})).body, "AUTH_FORBIDDEN");
      const desktop = await connect(token);
      expectFixedError(await desktop.call("mobile.watch"), "AUTH_FORBIDDEN");
    }
    const socket = await connect(device.token);
    expectFixedError(await socket.call("mobile.watch", { since: 4 }), "PROTOCOL_MESSAGE");
    // A refused watch started nothing.
    await start(h.tokens.alice);
    await quiet();
    expect(socket.pushed).toEqual([]);
  });

  it("closes the feed's socket when the credential is revoked, with 4401", async () => {
    const device = await enroll();
    const socket = await connect(device.token);
    expect(await socket.call("mobile.watch")).toMatchObject({ ok: true });
    await h.credentials.revoke(device.credentialId);
    expect(await socket.closed).toEqual({ code: MOBILE_CLOSE_CODES.authInvalid, reason: "AUTH_INVALID" });
    const count = socket.pushed.length;
    await start(h.tokens.alice);
    await quiet();
    expect(socket.pushed).toHaveLength(count);
  });

  it("closes the feed's socket when the enrollment is revoked under a live credential, with 4403", async () => {
    const device = await enroll();
    const socket = await connect(device.token);
    expect(await socket.call("mobile.watch")).toMatchObject({ ok: true });
    // The record alone: the credential still authenticates, and the device may read nothing.
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!.revokedAt = new Date().toISOString();
    });
    expect(await socket.closed).toEqual({ code: MOBILE_CLOSE_CODES.forbidden, reason: "AUTH_FORBIDDEN" });
    expect(socket.pushed).toEqual([]);
  });

  it("announces a changed policy as a session invalidation, on an otherwise idle feed", async () => {
    const device = await enroll();
    const socket = await connect(device.token);
    expect(await socket.call("mobile.watch")).toMatchObject({ ok: true });
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!.policyRevision = "policy-0002";
    });
    await socket.until(() => socket.invalidations.length > 0);
    expect(socket.invalidations).toEqual([{ collection: "session", reason: "policy" }]);
    expect(((await socket.call("mobile.session")).result as MobileSessionPacket).context.policyRevision).toBe(
      "policy-0002",
    );
  });

  it("holds an enrollment to one socket: the newer replaces the older, with 4409", async () => {
    const device = await enroll();
    const other = await enroll();
    const first = await connect(device.token);
    const bystander = await connect(other.token);
    expect(await first.call("mobile.watch")).toMatchObject({ ok: true });
    expect(await bystander.call("mobile.watch")).toMatchObject({ ok: true });
    const second = await connect(device.token);
    expect(await first.closed).toEqual({ code: MOBILE_CLOSE_CODES.superseded, reason: "MOBILE_SUPERSEDED" });
    // The replaced socket's feed is gone with it; the newer one watches for itself.
    expect(await second.call("mobile.watch")).toMatchObject({ ok: true });
    const runId = await start(h.tokens.alice);
    await second.until(() => second.invalidations.some((i) => i.runId === runId));
    await bystander.until(() => bystander.invalidations.some((i) => i.runId === runId));
    expect(first.pushed).toEqual([]);
    // Another enrollment, and a desktop credential opening many sockets, are untouched.
    expect(bystander.ws.readyState).toBe(WebSocket.OPEN);
    const desktops = [await connect(h.tokens.owner), await connect(h.tokens.owner)];
    for (const desktop of desktops)
      expect(await desktop.call("hello", { client: "t", protocol: PROTOCOL_VERSION })).toMatchObject({ ok: true });
    // Closing the newer one frees the enrollment: a third connects and nothing is closed for it.
    second.ws.close();
    await second.closed;
    const third = await connect(device.token);
    expect(await third.call("mobile.session")).toMatchObject({ ok: true });
  });

  it("refuses past the read allowance over the wire, and leaves another enrollment alone", async () => {
    const device = await enroll();
    const other = await enroll();
    const replies = await Promise.all(
      Array.from({ length: MOBILE_READS_PER_MINUTE + 30 }, () => h.rpc(device.token, "mobile.session", {})),
    );
    const refused = replies.filter((r) => !r.body.ok);
    // The burst is the bucket's size, give or take what refilled while it ran.
    expect(refused.length).toBeGreaterThanOrEqual(20);
    expect(refused.length).toBeLessThanOrEqual(30);
    for (const reply of refused) expectFixedError(reply.body, "MOBILE_RATE_LIMITED");
    expect((await h.rpc(other.token, "mobile.session", {})).body).toMatchObject({ ok: true });
    // A refusal for asking too often is not a denial, and is not audited as one.
    expect(h.audit.records.filter((r) => r.actor?.credential === device.credentialId)).toEqual([]);
  });

  // ---------------------------------------------------------------- renewal

  const renewProof = (
    device: Device,
    nonce: string,
    overrides: Partial<Parameters<typeof mobileRenewProofMessage>[0]> = {},
  ) =>
    sign(
      "sha256",
      Buffer.from(
        mobileRenewProofMessage({
          enrollmentId: device.enrollmentId,
          workspaceId: WORKSPACE,
          credentialId: device.credentialId,
          nonce,
          ...overrides,
        }),
        "utf8",
      ),
      device.phone.privateKey,
    ).toString("base64");
  const challengeOf = async (device: Device, token = device.token): Promise<string> => {
    const reply = (await h.rpc(token, "mobile.renew", {})).body;
    expect(reply).toMatchObject({
      ok: true,
      result: { state: "challenge", enrollmentId: device.enrollmentId, credentialId: device.credentialId },
    });
    const result = reply.result as Extract<MobileRenewResult, { state: "challenge" }>;
    expect(JSON.stringify(result)).not.toContain("orrery_");
    expect(Date.parse(result.challenge.expiresAt)).toBeGreaterThan(Date.now());
    return result.challenge.nonce;
  };
  const record = (device: Device) => registry.read().devices.find((d) => d.enrollmentId === device.enrollmentId)!;

  it("renews against the enrolled key: a new credential for 30 days, and the old one ends", async () => {
    const device = await enroll(OWNED, "alice");
    const socket = await connect(device.token);
    expect(await socket.call("mobile.watch")).toMatchObject({ ok: true });
    const nonce = await challengeOf(device);
    // A challenge alone changed no authority.
    expect(record(device).credentialId).toBe(device.credentialId);

    const before = Date.now();
    const reply = (await h.rpc(device.token, "mobile.renew", { proof: renewProof(device, nonce) })).body;
    expect(reply).toMatchObject({ ok: true, result: { state: "renewed" } });
    const { credential } = reply.result as Extract<MobileRenewResult, { state: "renewed" }>;
    expect(credential).toMatchObject({
      enrollmentId: device.enrollmentId,
      workspaceId: WORKSPACE,
      principalId: "alice",
      policyRevision: "policy-0001",
    });
    expect(credential.credentialId).not.toBe(device.credentialId);
    expect(credential.token).not.toBe(device.token);
    // Sliding: 30 days from the renewal, not from the enrollment.
    const days = (Date.parse(credential.expiresAt) - before) / 86_400_000;
    expect(days).toBeGreaterThan(DEVICE_CREDENTIAL_TTL_DAYS - 0.01);
    expect(days).toBeLessThan(DEVICE_CREDENTIAL_TTL_DAYS + 0.01);
    expect(record(device)).toMatchObject({ credentialId: credential.credentialId, expiresAt: credential.expiresAt });
    expect(record(device).renewal).toBeUndefined();
    expect(record(device).revokedAt).toBeUndefined();

    // The old bearer is dead everywhere, and its socket closes.
    expectFixedError((await h.rpc(device.token, "mobile.session", {})).body, "AUTH_INVALID");
    expect(await socket.closed).toEqual({ code: MOBILE_CLOSE_CODES.authInvalid, reason: "AUTH_INVALID" });
    // The new one reads as the same device, with the same scope and grants and nothing more.
    const session = (await h.rpc(credential.token, "mobile.session", {})).body.result as MobileSessionPacket;
    expect(session.context).toMatchObject({ enrollmentId: device.enrollmentId, principalId: "alice" });
    expect(session.data.credentialExpiresAt).toBe(credential.expiresAt);
    expect(session.data.visibility).toEqual({ runs: "owned", workflows: "*" });
    const renewed = h.credentials.list().find((c) => c.id === credential.credentialId)!;
    expect(renewed).toMatchObject({ principal: "alice", permissions: [], mobilePermissions: ["mobile.read"] });
    expectFixedError((await h.rpc(credential.token, "hello", {})).body, "AUTH_FORBIDDEN");
    // It is audited as a mutation, and the audit log holds no token.
    const audited = h.audit.records.filter((r) => r.operation === "mobile.renew");
    expect(audited.some((r) => r.outcome === "succeeded" && r.reason === "credential-renewed")).toBe(true);
    expect(JSON.stringify(h.audit.records)).not.toContain(credential.token);
    // And it can renew again, with a proof over its own credential id.
    const next: Device = { ...device, token: credential.token, credentialId: credential.credentialId };
    const again = (await h.rpc(next.token, "mobile.renew", { proof: renewProof(next, await challengeOf(next)) })).body;
    expect(again).toMatchObject({ ok: true, result: { state: "renewed" } });
  });

  it("renews nothing for a copied bearer that does not hold the key", async () => {
    const device = await enroll();
    const others = [await enroll(), await enroll(), await enroll()];
    const thief = testPhone();
    const forged = (nonce: string) =>
      sign(
        "sha256",
        Buffer.from(
          mobileRenewProofMessage({
            enrollmentId: device.enrollmentId,
            workspaceId: WORKSPACE,
            credentialId: device.credentialId,
            nonce,
          }),
          "utf8",
        ),
        thief.privateKey,
      ).toString("base64");
    const untouched = JSON.stringify(h.credentials.list());
    // The bearer alone: a challenge, and never a credential, however often it asks.
    const nonce = await challengeOf(device);
    // A signature by another key.
    expectFixedError((await h.rpc(device.token, "mobile.renew", { proof: forged(nonce) })).body, "AUTH_FORBIDDEN");
    // That attempt spent the challenge: the real key's proof over the same nonce is now too late.
    expectFixedError(
      (await h.rpc(device.token, "mobile.renew", { proof: renewProof(device, nonce) })).body,
      "AUTH_FORBIDDEN",
    );
    // The right key over the wrong text: another enrollment, workspace, credential, or the
    // pairing delivery message.
    const wrong = [
      { enrollmentId: device.enrollmentId },
      { workspaceId: "22222222-2222-4222-8222-222222222222" },
      { credentialId: device.credentialId },
    ];
    for (const [index, overrides] of wrong.entries()) {
      const other = others[index]!;
      const proof = renewProof(other, await challengeOf(other), overrides);
      expectFixedError((await h.rpc(other.token, "mobile.renew", { proof })).body, "AUTH_FORBIDDEN");
      expect(record(other)).toMatchObject({ credentialId: other.credentialId });
    }
    // Nothing was issued, revoked or re-keyed, and the device still reads.
    expect(JSON.stringify(h.credentials.list())).toBe(untouched);
    expect(record(device)).toMatchObject({ credentialId: device.credentialId });
    expect(record(device).revokedAt).toBeUndefined();
    expect((await h.rpc(device.token, "mobile.session", {})).body).toMatchObject({ ok: true });
    // Each refusal is in the audit log with its reason, which the caller was never told.
    const reasons = h.audit.records.filter((r) => r.operation === "mobile.renew" && r.reason).map((r) => r.reason);
    expect(reasons).toContain("renew-proof");
    expect(reasons).toContain("renew-no-challenge");
    // Renewal attempts are limited on their own, without touching the read allowance.
    const burst = await Promise.all(
      Array.from({ length: MOBILE_RENEWALS_PER_MINUTE + 2 }, () => h.rpc(device.token, "mobile.renew", {})),
    );
    expect(burst.some((r) => r.body.error?.code === "MOBILE_RATE_LIMITED")).toBe(true);
    expect((await h.rpc(device.token, "mobile.session", {})).body).toMatchObject({ ok: true });
  });

  it("answers a nonce once: a replayed proof, a proof with no challenge and an expired one all fail", async () => {
    const device = await enroll();
    // No challenge was ever asked for.
    expectFixedError(
      (await h.rpc(device.token, "mobile.renew", { proof: renewProof(device, "made-up-nonce") })).body,
      "AUTH_FORBIDDEN",
    );
    // While a challenge is live, every challenge-only call gets that same one, with its first
    // expiry, as a pairing's delivery challenge does: an overlapping call ends no nonce.
    const asked = async () =>
      (
        (await h.rpc(device.token, "mobile.renew", {})).body.result as Extract<
          MobileRenewResult,
          { state: "challenge" }
        >
      ).challenge;
    const live = await asked();
    // (Six renewal calls a minute per enrollment: this test spends all six on `device`.)
    expect(await asked()).toEqual(live);
    // Past its expiry a new one is made.
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!.renewal!.expiresAt = new Date(
        Date.now() - 1000,
      ).toISOString();
    });
    const fresh = await asked();
    expect(fresh.nonce).not.toBe(live.nonce);
    // The expired nonce answers nothing, and that attempt spends the live one too.
    expectFixedError(
      (await h.rpc(device.token, "mobile.renew", { proof: renewProof(device, live.nonce) })).body,
      "AUTH_FORBIDDEN",
    );
    expect((await asked()).nonce).not.toBe(fresh.nonce);

    const second = await enroll();
    const used = await challengeOf(second);
    const proof = renewProof(second, used);
    const renewed = (await h.rpc(second.token, "mobile.renew", { proof })).body;
    expect(renewed).toMatchObject({ ok: true, result: { state: "renewed" } });
    const { credential } = renewed.result as Extract<MobileRenewResult, { state: "renewed" }>;
    // Replayed with the old bearer: that credential no longer exists.
    expectFixedError((await h.rpc(second.token, "mobile.renew", { proof })).body, "AUTH_INVALID");
    // Replayed with the new bearer: the nonce is spent, and it named the old credential.
    expectFixedError((await h.rpc(credential.token, "mobile.renew", { proof })).body, "AUTH_FORBIDDEN");
    expect(record(second).credentialId).toBe(credential.credentialId);
    expect((await h.rpc(credential.token, "mobile.session", {})).body).toMatchObject({ ok: true });

    // A challenge past its minute is refused, even with the right key.
    const third = await enroll();
    const late = await challengeOf(third);
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === third.enrollmentId)!.renewal!.expiresAt = new Date(
        Date.now() - 1000,
      ).toISOString();
    });
    expectFixedError(
      (await h.rpc(third.token, "mobile.renew", { proof: renewProof(third, late) })).body,
      "AUTH_FORBIDDEN",
    );
    // The pairing delivery signature is not a renewal proof, and malformed parameters are refused.
    const fourth = await enroll();
    const n = await challengeOf(fourth);
    const delivery = sign(
      "sha256",
      Buffer.from(
        pairingDeliveryProofMessage({
          pairingId: fourth.enrollmentId,
          enrollmentId: fourth.enrollmentId,
          workspaceId: WORKSPACE,
          nonce: n,
        }),
        "utf8",
      ),
      fourth.phone.privateKey,
    ).toString("base64");
    expectFixedError((await h.rpc(fourth.token, "mobile.renew", { proof: delivery })).body, "AUTH_FORBIDDEN");
    expectFixedError((await h.rpc(fourth.token, "mobile.renew", { proof: 7 })).body, "PROTOCOL_MESSAGE");
    expectFixedError((await h.rpc(fourth.token, "mobile.renew", { nonce: n })).body, "PROTOCOL_MESSAGE");
  });

  it("does not renew a revoked enrollment, whatever its key signs", async () => {
    const device = await enroll();
    const nonce = await challengeOf(device);
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!.revokedAt = new Date().toISOString();
    });
    expectFixedError(
      (await h.rpc(device.token, "mobile.renew", { proof: renewProof(device, nonce) })).body,
      "AUTH_FORBIDDEN",
    );
    expectFixedError((await h.rpc(device.token, "mobile.renew", {})).body, "AUTH_FORBIDDEN");
  });
});
