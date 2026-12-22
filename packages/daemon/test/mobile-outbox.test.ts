/**
 * The attention outbox (#475): which enrollments are alerted, when, how often, and with what.
 * Driven with fake attention projections, a fake push provider and a clock the test moves, over
 * real files: the device registry, the push address file and the outbox journal.
 *
 * Held here: the tiers (a permission ask at once, a gate after sixty seconds, a failure once);
 * dedupe across passes and across restarts; a restart at each boundary of a pass; withdrawal of
 * what was answered or revoked before it left; the recheck between the durable enqueue and the
 * provider handoff (an item resolved, moved out of view or expired, the enrollment's authority or
 * address changed, during the journal write or another device's send, or while the final
 * projection read or run authorization is in flight); the count-free failure
 * template; expiry; retry with backoff on 429, 5xx and network failures; `unregistered` deleting only the address that was sent to; saturation; and that no
 * secret planted in what waits ever appears in a payload. The last block runs the same through
 * an FCM address (#1848): one outbox, one journal, one backoff for both services.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  MOBILE_PUSH_COLLAPSE_KEY,
  MobilePushFcmDataSchema,
  MobilePushPayloadSchema,
  type DevicePushHealth,
  type MobilePushPayload,
} from "@orrery/protocol";
import {
  FAILURE_ALERT_WINDOW_MS,
  FakePushProvider,
  GATE_ALERT_DELAY_MS,
  MobileOutbox,
  OUTBOX_ENTRY_TTL_MS,
  OUTBOX_MAX_TRACKED_PER_ENROLLMENT,
  PUSH_BACKOFF_BASE_MS,
  PushAddressBook,
  pushBackoffMs,
  readPushHealth,
  renderPushPayload,
  type PushAddress,
  type PushSend,
  type PushSendResult,
  type MobileSourceAttention,
  type OutboxBoundary,
} from "@orrery/daemon";
import { CredentialStore, DeviceRegistry, type DeviceRecord, type Principal } from "../src/auth/index.js";
import { removePushAddress } from "../src/auth/devices.js";

const TOKEN_A = "a".repeat(64);
const TOKEN_B = "b".repeat(64);
/** Synthetic FCM registration tokens (#1848). */
const FCM_A = `fcmA0000001:APA91b${"a_B-9".repeat(28)}`;
const FCM_B = `fcmB0000002:APA91b${"c-D_8".repeat(28)}`;
const T0 = Date.UTC(2026, 11, 10, 12, 0, 0);

let dir: string;
let clock: number;
let registry: DeviceRegistry;
let credentials: CredentialStore;
let addresses: PushAddressBook;
let provider: FakePushProvider;
/** What waits, per enrollment id: what the projection answers for that device's principal. */
let waiting: Map<string, { items: MobileSourceAttention[]; waiting: number }>;
/** Runs no device may read. */
let hidden: Set<string>;
let failSource: boolean;
let enrolled = 0;

interface Deferred {
  promise: Promise<void>;
  resolve: () => void;
}
function deferred(): Deferred {
  let resolve!: () => void;
  const promise = new Promise<void>((r) => (resolve = r));
  return { promise, resolve };
}
/**
 * A delayed read: when armed, the next projection read or run authorization signals `entered`
 * and then waits on `release` before it answers, so a test can change the world mid-await.
 */
let stall: { at: "projection" | "authorization"; entered: Deferred; release: Deferred } | undefined;
async function maybeStall(at: "projection" | "authorization"): Promise<void> {
  if (stall?.at !== at) return;
  const armed = stall;
  stall = undefined;
  armed.entered.resolve();
  await armed.release.promise;
}

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-outbox-"));
  clock = T0;
  registry = new DeviceRegistry({ file: join(dir, "devices.json") });
  credentials = new CredentialStore({ now: () => new Date(clock) });
  addresses = new PushAddressBook(join(dir, "device-push.json"));
  provider = new FakePushProvider();
  waiting = new Map();
  hidden = new Set();
  failSource = false;
  stall = undefined;
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const iso = (at: number) => new Date(at).toISOString();
const journalFile = () => join(dir, "mobile-outbox.json");

function outbox(boundary?: (point: OutboxBoundary) => void, p: FakePushProvider = provider): MobileOutbox {
  return new MobileOutbox({
    file: journalFile(),
    registry,
    credentials,
    addresses,
    provider: p,
    attention: [
      {
        read: async (principal: Principal) => {
          if (failSource) throw new Error("source down");
          const answer = structuredClone(waiting.get(principal.device!.enrollmentId) ?? { items: [], waiting: 0 });
          await maybeStall("projection");
          return answer;
        },
      },
    ],
    allowsRun: async (_principal, runId) => {
      const allowed = !hidden.has(runId);
      await maybeStall("authorization");
      return allowed;
    },
    now: () => new Date(clock),
    ...(boundary ? { boundary } : {}),
  });
}

const fcm = (token: string): PushAddress => ({ provider: "fcm", token, topic: "com.example.orrery" });

async function enroll(
  token = TOKEN_A,
  address: PushAddress = { token, environment: "sandbox", topic: "com.example.orrery" },
): Promise<{ enrollmentId: string; credentialId: string }> {
  const enrollmentId = `enrollment-${String(++enrolled).padStart(4, "0")}`;
  const issued = await credentials.issue({
    principal: "owner",
    scope: { workflows: "*", runs: "all" },
    device: { enrollmentId, audience: "mobile" },
    mobilePermissions: ["mobile.read"],
    ttlMs: 30 * 24 * 3_600_000,
  });
  await registry.transaction((draft) => {
    draft.devices.push({
      enrollmentId,
      principal: "owner",
      credentialId: issued.credential.id,
      deviceKey: "synthetic-key",
      label: "phone",
      platform: "ios",
      appVersion: "1.0.0",
      scope: { workflows: "*", runs: "all" },
      policy: { mode: "read-only" },
      policyRevision: "policy-0001",
      createdAt: iso(clock),
      expiresAt: iso(clock + 30 * 24 * 3_600_000),
    });
  });
  await addresses.register(enrollmentId, address, new Date(clock), () => undefined);
  waiting.set(enrollmentId, { items: [], waiting: 0 });
  return { enrollmentId, credentialId: issued.credential.id };
}

const ask = (over: Partial<MobileSourceAttention> = {}): MobileSourceAttention => ({
  source: "permission",
  runId: "run-0001",
  stepRunId: "step-0001",
  requestId: "ask-0001",
  lifetime: "live",
  state: "pending",
  owner: "available",
  openedAt: iso(clock),
  ...over,
});
const gate = (over: Partial<MobileSourceAttention> = {}) =>
  ask({ source: "gate", lifetime: "durable", requestId: "gate-0001", ...over });
const failure = (over: Partial<MobileSourceAttention> = {}) =>
  ask({
    source: "failure",
    lifetime: "durable",
    owner: "unknown",
    requestId: undefined,
    stepRunId: undefined,
    ...over,
  });

function set(enrollmentId: string, items: MobileSourceAttention[], count = items.length): void {
  waiting.set(enrollmentId, { items, waiting: count });
}

describe("tiers", () => {
  it("alerts a permission ask at once, once, with the fixed payload", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    const box = outbox();
    await box.reconcile();
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    const [sent] = provider.sent;
    expect(sent!.request).toMatchObject({
      address: { token: TOKEN_A, environment: "sandbox", topic: "com.example.orrery" },
      badge: 1,
      collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
      expiresAt: iso(T0 + OUTBOX_ENTRY_TTL_MS),
    });
    expect(sent!.payload).toEqual({
      aps: {
        alert: { "loc-key": "ATTENTION_WAITING", "loc-args": ["1"] },
        badge: 1,
        "thread-id": "attention",
        category: "ORRERY_ATTENTION",
      },
      h: sent!.request.template.hint,
    });
    expect(MobilePushPayloadSchema.parse(sent!.payload)).toEqual(sent!.payload);
    expect(box.journal().entries).toMatchObject([{ state: "sent", tier: "permission", subject: "ask-0001" }]);
  });

  it("alerts a gate only after sixty seconds still pending", async () => {
    const device = await enroll();
    set(device.enrollmentId, [gate()]);
    const box = outbox();
    clock += GATE_ALERT_DELAY_MS - 1;
    await box.reconcile();
    expect(provider.sent).toHaveLength(0);
    clock += 1;
    await box.reconcile();
    clock += 60_000;
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("never alerts a gate answered within its sixty seconds", async () => {
    const device = await enroll();
    set(device.enrollmentId, [gate()]);
    const box = outbox();
    clock += 30_000;
    await box.reconcile();
    set(device.enrollmentId, []);
    clock += 60_000;
    await box.reconcile();
    expect(provider.sent).toHaveLength(0);
  });

  it("alerts a gate that reopens as a new revision", async () => {
    const device = await enroll();
    set(device.enrollmentId, [gate({ openedAt: iso(T0 - GATE_ALERT_DELAY_MS) })]);
    const box = outbox();
    await box.reconcile();
    set(device.enrollmentId, [gate({ openedAt: iso(T0 + 1_000) })]);
    clock += GATE_ALERT_DELAY_MS + 1_000;
    await box.reconcile();
    await box.reconcile();
    expect(provider.sent).toHaveLength(2);
  });

  it("alerts a failure once, and never one from before the address or outside the window", async () => {
    const device = await enroll();
    clock += 1_000;
    set(
      device.enrollmentId,
      [failure({ runId: "run-before", openedAt: iso(T0 - 1) }), failure({ runId: "run-after", openedAt: iso(clock) })],
      0,
    );
    const box = outbox();
    await box.reconcile();
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    expect(box.journal().entries.map((e) => e.subject)).toEqual(["run-after"]);
    // The waiting count is what waits on an answer; a failure does not add to it.
    expect(provider.sent[0]!.request.badge).toBe(0);
    clock += FAILURE_ALERT_WINDOW_MS + 1;
    set(device.enrollmentId, [failure({ runId: "run-late", openedAt: iso(clock - FAILURE_ALERT_WINDOW_MS - 1) })], 0);
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("ignores what is not pending, sources it does not tier, and runs the device may not read", async () => {
    const device = await enroll();
    hidden.add("run-hidden");
    set(device.enrollmentId, [
      ask({ state: "expired" }),
      ask({ requestId: "ask-answered", state: "answered" }),
      ask({ source: "question", requestId: "q-1" }),
      ask({ runId: "run-hidden", requestId: "ask-hidden" }),
    ]);
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(0);
  });

  it("sends one alert per device per pass, carrying the device's own count", async () => {
    const one = await enroll(TOKEN_A);
    const two = await enroll(TOKEN_B);
    set(one.enrollmentId, [ask({ requestId: "a-1" }), ask({ requestId: "a-2" }), ask({ requestId: "a-3" })]);
    set(two.enrollmentId, [ask({ requestId: "b-1" })], 4);
    await outbox().reconcile();
    expect(provider.sent.map((s) => [s.request.address.token, s.request.badge])).toEqual([
      [TOKEN_A, 3],
      [TOKEN_B, 4],
    ]);
    expect(new Set(provider.sent.map((s) => s.request.template.hint)).size).toBe(2);
  });
});

describe("who is alerted", () => {
  it("never alerts a revoked enrollment, a revoked credential or a device with no address", async () => {
    const revoked = await enroll();
    const credentialGone = await enroll();
    const noAddress = await enroll();
    for (const d of [revoked, credentialGone, noAddress]) set(d.enrollmentId, [ask()]);
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === revoked.enrollmentId)!.revokedAt = iso(clock);
    });
    await credentials.revoke(credentialGone.credentialId);
    await addresses.unregister(noAddress.enrollmentId);
    await outbox().reconcile();
    expect(provider.sent).toEqual([]);
  });

  it("withdraws a queued alert when the device is revoked before it is sent", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    let revokeNow = true;
    const box = outbox(async (point) => {
      if (point === "persisted" && revokeNow) {
        revokeNow = false;
        await credentials.revoke(device.credentialId);
      }
    });
    await box.reconcile();
    expect(provider.sent).toEqual([]);
    expect(box.journal().entries).toMatchObject([{ state: "withdrawn" }]);
    await box.reconcile();
    expect(provider.sent).toEqual([]);
    expect(box.journal().entries).toEqual([]);
  });

  it("leaves a device's entries alone while its source cannot be read", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "retry", errorClass: "server" });
    const box = outbox();
    await box.reconcile();
    failSource = true;
    await box.reconcile();
    expect(box.journal().entries).toMatchObject([{ state: "queued", attempts: 1 }]);
    failSource = false;
    clock += PUSH_BACKOFF_BASE_MS;
    await box.reconcile();
    expect(provider.sent).toHaveLength(2);
    expect(box.journal().entries).toMatchObject([{ state: "sent" }]);
  });
});

describe("recheck before the provider", () => {
  /** A fake provider that runs `during` while a send is with it, as a slow provider would. */
  class SlowProvider extends FakePushProvider {
    constructor(private readonly during: (request: PushSend) => Promise<void>) {
      super();
    }
    override async send(request: PushSend): Promise<PushSendResult> {
      const result = await super.send(request);
      await this.during(request);
      return result;
    }
  }
  const once = (point: OutboxBoundary, act: () => void | Promise<void>) => {
    let done = false;
    return async (at: OutboxBoundary) => {
      if (at === point && !done) {
        done = true;
        await act();
      }
    };
  };

  it("never sends an item resolved between the durable enqueue and the provider handoff", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    let onDisk: unknown;
    const box = outbox(
      once("persisted", async () => {
        onDisk = JSON.parse(await readFile(journalFile(), "utf8"));
        set(device.enrollmentId, []);
      }),
    );
    await box.reconcile();
    // It was durably enqueued as sending, then answered before the provider saw it.
    expect(onDisk).toMatchObject({ entries: [{ state: "sending", attempts: 1 }] });
    expect(provider.sent).toEqual([]);
    expect(box.journal().entries).toMatchObject([{ state: "withdrawn" }]);
    await box.reconcile();
    expect(provider.sent).toEqual([]);
  });

  it("sends only what is still due, with the count and badge read at handoff", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask({ requestId: "ask-1" }), ask({ requestId: "ask-2" }), ask({ requestId: "ask-3" })]);
    const box = outbox(once("persisted", () => set(device.enrollmentId, [ask({ requestId: "ask-2" })])));
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    expect(provider.sent[0]!.request.badge).toBe(1);
    expect(provider.sent[0]!.payload.aps).toMatchObject({ alert: { "loc-args": ["1"] }, badge: 1 });
    const states = Object.fromEntries(box.journal().entries.map((e) => [e.subject, e.state]));
    expect(states).toEqual({ "ask-1": "withdrawn", "ask-2": "sent", "ask-3": "withdrawn" });
  });

  it("drops an item resolved while an earlier device's send is with the provider", async () => {
    const one = await enroll(TOKEN_A);
    const two = await enroll(TOKEN_B);
    set(one.enrollmentId, [ask({ requestId: "a-1" })]);
    set(two.enrollmentId, [ask({ requestId: "b-1" }), ask({ requestId: "b-2" })]);
    const slow = new SlowProvider(async (request) => {
      if (request.address.token === TOKEN_A) set(two.enrollmentId, [ask({ requestId: "b-2" })]);
    });
    await outbox(undefined, slow).reconcile();
    expect(slow.sent.map((s) => [s.request.address.token, s.request.badge])).toEqual([
      [TOKEN_A, 1],
      [TOKEN_B, 1],
    ]);
    // And when everything of the second device resolves during the first send, nothing goes to it.
    const three = await enroll(TOKEN_A.replace(/a/g, "c"));
    const four = await enroll(TOKEN_B.replace(/b/g, "d"));
    set(one.enrollmentId, []);
    set(two.enrollmentId, []);
    set(three.enrollmentId, [ask({ requestId: "c-1" })]);
    set(four.enrollmentId, [ask({ requestId: "d-1" })]);
    const slower = new SlowProvider(async () => set(four.enrollmentId, []));
    await outbox(undefined, slower).reconcile();
    expect(slower.sent.map((s) => s.request.address.token)).toEqual(["c".repeat(64)]);
  });

  it("withdraws an item that moved out of the device's view before handoff", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    const box = outbox(once("persisted", () => void hidden.add("run-0001")));
    await box.reconcile();
    expect(provider.sent).toEqual([]);
    expect(box.journal().entries).toMatchObject([{ state: "withdrawn" }]);
  });

  it("expires an item whose time ran out before handoff, and never sends it late", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    const box = outbox(
      once("persisted", () => {
        clock += OUTBOX_ENTRY_TTL_MS;
      }),
    );
    await box.reconcile();
    expect(provider.sent).toEqual([]);
    expect(box.journal().entries).toMatchObject([{ state: "expired" }]);
  });

  const changes: [string, (d: DeviceRecord) => void][] = [
    ["its policy revision", (d) => void (d.policyRevision = "policy-0002")],
    ["its scope", (d) => void (d.scope = { workflows: ["one"], runs: "all" })],
  ];
  for (const [name, change] of changes)
    it(`withdraws when the enrollment's ${name} changed before handoff`, async () => {
      const device = await enroll();
      set(device.enrollmentId, [ask()]);
      const box = outbox(
        once("persisted", () =>
          registry.transaction((draft) => {
            change(draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!);
          }),
        ),
      );
      await box.reconcile();
      expect(provider.sent).toEqual([]);
      expect(box.journal().entries).toMatchObject([{ state: "withdrawn" }]);
    });

  it("withdraws when the address was replaced, even with the same token", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    const box = outbox(
      once("persisted", () =>
        addresses.register(
          device.enrollmentId,
          { token: TOKEN_A, environment: "production", topic: "com.example.orrery" },
          new Date(clock),
          () => undefined,
        ),
      ),
    );
    await box.reconcile();
    expect(provider.sent).toEqual([]);
    expect(box.journal().entries).toMatchObject([{ state: "withdrawn" }]);
  });

  // The final recheck's own reads await the projections and the run authorization. A device
  // revoked, expired or re-addressed while those reads are in flight is caught after them.
  const midRead: [string, (enrollmentId: string) => Promise<unknown>][] = [
    [
      "the enrollment is revoked",
      (id) =>
        registry.transaction((draft) => {
          draft.devices.find((d) => d.enrollmentId === id)!.revokedAt = iso(clock);
        }),
    ],
    [
      "the enrollment expires",
      (id) =>
        registry.transaction((draft) => {
          draft.devices.find((d) => d.enrollmentId === id)!.expiresAt = iso(clock);
        }),
    ],
    [
      "the address is replaced",
      (id) =>
        addresses.register(
          id,
          { token: TOKEN_B, environment: "sandbox", topic: "com.example.orrery" },
          new Date(clock + 1),
          () => undefined,
        ),
    ],
  ];
  for (const phase of ["projection", "authorization"] as const)
    for (const [name, act] of midRead)
      it(`sends nothing when ${name} while the final ${phase} read is in flight`, async () => {
        const device = await enroll();
        set(device.enrollmentId, [ask()]);
        const entered = deferred();
        const release = deferred();
        // Armed once the entry is durably `sending`, so it stalls the final recheck's read.
        const box = outbox(
          once("persisted", () => {
            stall = { at: phase, entered, release };
          }),
        );
        const pass = box.reconcile();
        await entered.promise;
        // The read has captured the old enrollment and address and is now waiting.
        expect(box.journal().entries).toMatchObject([{ state: "sending", attempts: 1 }]);
        await act(device.enrollmentId);
        release.resolve();
        await pass;
        expect(provider.sent).toEqual([]);
        expect(box.journal().entries).toMatchObject([{ state: "withdrawn", attempts: 1 }]);
        await box.reconcile();
        expect(provider.sent).toEqual([]);
      });

  it("sends after a stalled final read when nothing changed meanwhile", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    const entered = deferred();
    const release = deferred();
    const box = outbox(
      once("persisted", () => {
        stall = { at: "authorization", entered, release };
      }),
    );
    const pass = box.reconcile();
    await entered.promise;
    release.resolve();
    await pass;
    expect(provider.sent.map((s) => s.request.address.token)).toEqual([TOKEN_A]);
    expect(box.journal().entries).toMatchObject([{ state: "sent" }]);
  });

  it("holds the alert, unsent, when the sources cannot be read at handoff", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    const box = outbox(
      once("persisted", () => {
        failSource = true;
      }),
    );
    await box.reconcile();
    expect(provider.sent).toEqual([]);
    expect(box.journal().entries).toMatchObject([{ state: "queued", attempts: 0 }]);
    failSource = false;
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
  });
});

describe("failure-only alerts", () => {
  const failed = (hint: string): MobilePushPayload => ({
    aps: { alert: { "loc-key": "ATTENTION_FAILED" }, badge: 0, "thread-id": "attention", category: "ORRERY_ATTENTION" },
    h: hint,
  });

  it("announce a failed run with the count-free template and a cleared badge", async () => {
    const device = await enroll();
    clock += 1_000;
    set(device.enrollmentId, [failure({ openedAt: iso(clock) })], 0);
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
    const [sent] = provider.sent;
    expect(sent!.request.template).toEqual({ kind: "attention-failed", hint: sent!.request.template.hint });
    expect(sent!.request.badge).toBe(0);
    expect(sent!.payload).toEqual(failed(sent!.request.template.hint));
    expect(JSON.stringify(sent!.payload)).not.toContain("loc-args");
  });

  it("use the count template when something also waits on an answer", async () => {
    const device = await enroll();
    clock += 1_000;
    set(device.enrollmentId, [ask(), failure({ openedAt: iso(clock) })], 1);
    await outbox().reconcile();
    expect(provider.sent[0]!.payload.aps).toMatchObject({
      alert: { "loc-key": "ATTENTION_WAITING", "loc-args": ["1"] },
      badge: 1,
    });
  });

  it("fall back to the failure template when the waiting item resolved before handoff", async () => {
    const device = await enroll();
    clock += 1_000;
    const fail = failure({ openedAt: iso(clock) });
    set(device.enrollmentId, [ask(), fail], 1);
    const box = outbox(async (point) => {
      if (point === "persisted") set(device.enrollmentId, [fail], 0);
    });
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    expect(provider.sent[0]!.payload).toEqual(failed(provider.sent[0]!.request.template.hint));
  });

  it("never announce zero waiting: with nothing waiting and no failure, nothing is sent", async () => {
    const device = await enroll();
    // A source that lists an ask but counts nothing waiting: there is nothing true to announce.
    set(device.enrollmentId, [ask()], 0);
    const box = outbox();
    await box.reconcile();
    expect(provider.sent).toEqual([]);
    expect(box.journal().entries).toMatchObject([{ state: "withdrawn" }]);
  });

  it("refuse a badge that does not match the template", () => {
    const hint = "A".repeat(22);
    expect(() => renderPushPayload({ template: { kind: "attention-failed", hint }, badge: 2 })).toThrow();
    expect(() => renderPushPayload({ template: { kind: "attention-waiting", waiting: 2, hint }, badge: 0 })).toThrow();
    expect(() => renderPushPayload({ template: { kind: "attention-waiting", waiting: 0, hint }, badge: 0 })).toThrow();
  });
});

describe("restart", () => {
  class Crash extends Error {}
  const crashAt = (at: OutboxBoundary) => (point: OutboxBoundary) => {
    if (point === at) throw new Crash(at);
  };

  it("before anything is written: decides again and sends once", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    await expect(outbox(crashAt("planned")).reconcile()).rejects.toBeInstanceOf(Crash);
    expect(provider.sent).toHaveLength(0);
    await outbox().reconcile();
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("after the alert is recorded as sending, before the provider: sends once", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    await expect(outbox(crashAt("persisted")).reconcile()).rejects.toBeInstanceOf(Crash);
    expect(provider.sent).toHaveLength(0);
    expect(JSON.parse(await readFile(journalFile(), "utf8"))).toMatchObject({
      entries: [{ state: "sending", attempts: 1 }],
    });
    await outbox().reconcile();
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("after the provider accepted, before the answer is recorded: sends again, under the same collapse key", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    await expect(outbox(crashAt("sent")).reconcile()).rejects.toBeInstanceOf(Crash);
    expect(provider.sent).toHaveLength(1);
    await outbox().reconcile();
    await outbox().reconcile();
    // At least once: the repeat replaces the first on the phone.
    expect(provider.sent).toHaveLength(2);
    expect(new Set(provider.sent.map((s) => s.request.collapseKey))).toEqual(new Set([MOBILE_PUSH_COLLAPSE_KEY]));
  });

  it("after the answer is recorded: sends nothing more", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    await outbox().reconcile();
    await outbox().reconcile();
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("does not repeat an alert when the item is answered while the daemon was down", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    await expect(outbox(crashAt("persisted")).reconcile()).rejects.toBeInstanceOf(Crash);
    set(device.enrollmentId, []);
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(0);
  });

  it("reads an unreadable journal as empty", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    await writeFile(journalFile(), "{ not json");
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
  });
});

describe("duplicates and saturation", () => {
  it("runs one pass at a time and dedupes concurrent reconciles", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    const box = outbox();
    await Promise.all([box.reconcile(), box.reconcile(), box.reconcile()]);
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("stays bounded with more waiting than it tracks, and alerts once with the whole count", async () => {
    const device = await enroll();
    const many = Array.from({ length: 1_500 }, (_, i) =>
      ask({ requestId: `ask-${String(i).padStart(5, "0")}`, openedAt: iso(T0 - i) }),
    );
    set(device.enrollmentId, many);
    const box = outbox();
    await box.reconcile();
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    expect(provider.sent[0]!.request.badge).toBe(1_500);
    expect(box.journal().entries).toHaveLength(OUTBOX_MAX_TRACKED_PER_ENROLLMENT);
    // Answering the tracked ones brings newer ones in, which are new to the device.
    set(device.enrollmentId, many.slice(0, many.length - OUTBOX_MAX_TRACKED_PER_ENROLLMENT));
    await box.reconcile();
    expect(provider.sent).toHaveLength(2);
    expect(box.journal().entries.length).toBeLessThanOrEqual(OUTBOX_MAX_TRACKED_PER_ENROLLMENT);
  });

  it("forgets an entry once its item is no longer due", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    const box = outbox();
    await box.reconcile();
    set(device.enrollmentId, []);
    await box.reconcile();
    expect(box.journal().entries).toEqual([]);
  });
});

describe("provider answers", () => {
  const health = (id: string): DevicePushHealth | undefined =>
    readPushHealth(join(dir, "device-push.json"), journalFile()).get(id);

  for (const [name, answer, errorClass] of [
    ["429", { outcome: "retry", errorClass: "rate-limited" }, "rate-limited"],
    ["5xx", { outcome: "retry", errorClass: "server" }, "server"],
  ] as const)
    it(`backs off after ${name}, then sends, and keeps the error in health`, async () => {
      const device = await enroll();
      set(device.enrollmentId, [ask()]);
      provider.answer(answer, answer);
      const box = outbox();
      await box.reconcile();
      expect(health(device.enrollmentId)).toMatchObject({ registered: true, lastErrorClass: errorClass });
      expect(health(device.enrollmentId)?.lastAcceptedAt).toBeUndefined();
      // Inside the first backoff nothing is sent, however often it reconciles.
      clock += PUSH_BACKOFF_BASE_MS - 1;
      await box.reconcile();
      expect(provider.sent).toHaveLength(1);
      clock += 1;
      await box.reconcile();
      expect(provider.sent).toHaveLength(2);
      // The second failure doubles the wait.
      clock += pushBackoffMs(2) - 1;
      await box.reconcile();
      expect(provider.sent).toHaveLength(2);
      clock += 1;
      await box.reconcile();
      expect(provider.sent).toHaveLength(3);
      expect(box.journal().entries).toMatchObject([{ state: "sent", attempts: 3 }]);
      expect(health(device.enrollmentId)).toMatchObject({
        lastAcceptedAt: iso(clock),
        lastErrorClass: errorClass,
        environment: "sandbox",
      });
    });

  it("honours a provider's longer retry-after, and reads a throw as a network failure", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "retry", errorClass: "rate-limited", retryAfterMs: 120_000 }, new Error("ECONNRESET"));
    const box = outbox();
    await box.reconcile();
    clock += 119_999;
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    clock += 1;
    await box.reconcile();
    expect(provider.sent).toHaveLength(2);
    expect(health(device.enrollmentId)).toMatchObject({ lastErrorClass: "network" });
  });

  it("expires an alert that cannot be sent in time, and never sends it late", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    for (let i = 0; i < 50; i++) provider.answer({ outcome: "retry", errorClass: "server" });
    const box = outbox();
    while (clock < T0 + OUTBOX_ENTRY_TTL_MS + 60_000) {
      await box.reconcile();
      clock += 30_000;
    }
    const sends = provider.sent.length;
    expect(sends).toBeGreaterThan(1);
    expect(sends).toBeLessThan(20);
    for (const s of provider.sent) expect(Date.parse(s.request.expiresAt)).toBe(T0 + OUTBOX_ENTRY_TTL_MS);
    // Still pending, still due: the expired entry is what keeps it from being queued again.
    expect(box.journal().entries).toMatchObject([{ state: "expired" }]);
    clock += 3_600_000;
    await box.reconcile();
    expect(provider.sent).toHaveLength(sends);
  });

  it("deletes the address on unregistered, and sends nothing more", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "unregistered" });
    const box = outbox();
    await box.reconcile();
    expect(addresses.read().has(device.enrollmentId)).toBe(false);
    expect(health(device.enrollmentId)).toEqual({
      registered: false,
      lastErrorClass: "unregistered",
      lastErrorAt: iso(clock),
    });
    set(device.enrollmentId, [ask(), ask({ requestId: "ask-0002" })]);
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("keeps an address registered while the unregistered answer was in flight", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "unregistered" });
    await outbox(async (point) => {
      if (point === "persisted")
        await addresses.register(
          device.enrollmentId,
          { token: TOKEN_B, environment: "production", topic: "com.example.orrery" },
          new Date(clock),
          () => undefined,
        );
    }).reconcile();
    // The address changed before the send: that alert was withdrawn, and the new one stays.
    expect(provider.sent).toHaveLength(0);
    expect(addresses.read().get(device.enrollmentId)?.token).toBe(TOKEN_B);
    // The first `unregistered` answer was never used: that alert did not leave.
    const box = outbox(async (point) => {
      if (point === "sent")
        await addresses.register(
          device.enrollmentId,
          { token: TOKEN_A, environment: "production", topic: "com.example.orrery" },
          new Date(clock),
          () => undefined,
        );
    });
    set(device.enrollmentId, [ask({ requestId: "ask-0002" })]);
    await box.reconcile();
    expect(provider.sent.map((s) => s.request.address.token)).toEqual([TOKEN_B]);
    expect(addresses.read().get(device.enrollmentId)?.token).toBe(TOKEN_A);
  });
});

describe("what never leaves", () => {
  it("puts none of the secrets planted in what waits into any payload or request", async () => {
    const CANARY = [
      "CANARY-RUN-7f3a",
      "CANARY-REQUEST-91bc",
      "CANARY-STEP-22de",
      "CANARY-SOURCE-5a10",
      "CANARY-ARTIFACT-c4d2",
    ];
    const device = await enroll();
    clock += 1_000;
    set(device.enrollmentId, [
      ask({ runId: CANARY[0]!, requestId: CANARY[1]!, stepRunId: CANARY[2]!, artifactIds: [CANARY[4]!] }),
      gate({ runId: CANARY[0]!, requestId: `${CANARY[1]}-gate`, openedAt: iso(T0 - GATE_ALERT_DELAY_MS) }),
      failure({ runId: `${CANARY[0]}-failed`, openedAt: iso(clock) }),
      ask({ source: CANARY[3]!, runId: CANARY[0]!, requestId: "x" }),
    ]);
    provider.answer({ outcome: "retry", errorClass: "server" });
    const box = outbox();
    await box.reconcile();
    clock += PUSH_BACKOFF_BASE_MS;
    await box.reconcile();
    expect(provider.sent.length).toBeGreaterThan(0);
    for (const sent of provider.sent) {
      const wire = JSON.stringify(sent);
      for (const secret of CANARY) expect(wire).not.toContain(secret);
      expect(MobilePushPayloadSchema.parse(sent.payload)).toEqual(sent.payload);
      expect(Object.keys(sent.request).sort()).toEqual(["address", "badge", "collapseKey", "expiresAt", "template"]);
      expect(Object.keys(sent.request.template).sort()).toEqual(["hint", "kind", "waiting"]);
    }
  });

  it("refuses a payload that is not the fixed template", () => {
    const good = {
      aps: {
        alert: { "loc-key": "ATTENTION_WAITING", "loc-args": ["1"] },
        badge: 1,
        "thread-id": "attention",
        category: "ORRERY_ATTENTION",
      },
      h: "A".repeat(22),
    };
    const failedGood = {
      aps: {
        alert: { "loc-key": "ATTENTION_FAILED" },
        badge: 0,
        "thread-id": "attention",
        category: "ORRERY_ATTENTION",
      },
      h: "A".repeat(22),
    };
    expect(MobilePushPayloadSchema.safeParse(good).success).toBe(true);
    expect(MobilePushPayloadSchema.safeParse(failedGood).success).toBe(true);
    for (const bad of [
      { ...good, run: "x" },
      { ...good, aps: { ...good.aps, alert: { ...good.aps.alert, body: "Ship it?" } } },
      { ...good, aps: { ...good.aps, alert: { ...good.aps.alert, "loc-args": ["Ship it?"] } } },
      { ...good, aps: { ...good.aps, category: "OTHER" } },
      { ...good, h: "not a hint" },
      // A count of zero is never announced; a failure alert carries no count and no badge.
      { ...good, aps: { ...good.aps, alert: { ...good.aps.alert, "loc-args": ["0"] }, badge: 0 } },
      { ...failedGood, aps: { ...failedGood.aps, alert: { "loc-key": "ATTENTION_FAILED", "loc-args": ["1"] } } },
      { ...failedGood, aps: { ...failedGood.aps, badge: 1 } },
      { ...failedGood, aps: { ...failedGood.aps, alert: { "loc-key": "ATTENTION_WAITING" } } },
    ])
      expect(MobilePushPayloadSchema.safeParse(bad).success).toBe(false);
  });
});

describe("FCM addresses (#1848), through the same outbox", () => {
  const health = (id: string): DevicePushHealth | undefined =>
    readPushHealth(join(dir, "device-push.json"), journalFile()).get(id);
  const enrollFcm = (token = FCM_A) => enroll(token, fcm(token));

  it("alerts with the same fixed payload, as FCM data, and labels acceptance as FCM's", async () => {
    const device = await enrollFcm();
    set(device.enrollmentId, [ask(), ask({ requestId: "ask-0002" })]);
    const box = outbox();
    await box.reconcile();
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    const [sent] = provider.sent;
    expect(sent!.request.address).toEqual({ provider: "fcm", token: FCM_A, topic: "com.example.orrery" });
    expect(sent!.fcmData).toEqual({
      locKey: "ATTENTION_WAITING",
      count: "2",
      badge: "2",
      threadId: "attention",
      category: "ORRERY_ATTENTION",
      h: sent!.request.template.hint,
    });
    expect(MobilePushFcmDataSchema.parse(sent!.fcmData)).toEqual(sent!.fcmData);
    // Accepted by FCM, and said so: not APNs, and not delivered, displayed or answered.
    expect(health(device.enrollmentId)).toEqual({
      registered: true,
      provider: "fcm",
      lastAcceptedAt: iso(clock),
      acceptedBy: "fcm",
    });
  });

  it("sends the count-free failure template as FCM data with a cleared badge", async () => {
    const device = await enrollFcm();
    clock += 1_000;
    set(device.enrollmentId, [failure({ openedAt: iso(clock) })], 0);
    await outbox().reconcile();
    expect(provider.sent.map((s) => s.fcmData)).toEqual([
      {
        locKey: "ATTENTION_FAILED",
        badge: "0",
        threadId: "attention",
        category: "ORRERY_ATTENTION",
        h: provider.sent[0]!.request.template.hint,
      },
    ]);
  });

  it("serves APNs and FCM devices in one pass, from one journal", async () => {
    const phone = await enroll();
    const android = await enrollFcm();
    set(phone.enrollmentId, [ask()]);
    set(android.enrollmentId, [ask({ requestId: "ask-0002" })]);
    const box = outbox();
    await box.reconcile();
    await box.reconcile();
    expect(provider.sent.map((s) => [s.request.address.provider, s.request.address.token])).toEqual([
      ["apns", TOKEN_A],
      ["fcm", FCM_A],
    ]);
    expect(box.journal().entries.map((e) => [e.enrollmentId, e.state])).toEqual([
      [phone.enrollmentId, "sent"],
      [android.enrollmentId, "sent"],
    ]);
    expect(health(phone.enrollmentId)).toMatchObject({ provider: "apns", acceptedBy: "apns" });
    expect(health(android.enrollmentId)).toMatchObject({ provider: "fcm", acceptedBy: "fcm" });
  });

  class Crash extends Error {}
  for (const [at, sends] of [
    ["planned", 1],
    ["persisted", 1],
    ["sent", 2],
  ] as const)
    it(`restarts at the ${at} boundary and sends ${sends === 1 ? "once" : "again, under the same collapse key"}`, async () => {
      const device = await enrollFcm();
      set(device.enrollmentId, [ask()]);
      await expect(
        outbox((point) => {
          if (point === at) throw new Crash(at);
        }).reconcile(),
      ).rejects.toBeInstanceOf(Crash);
      await outbox().reconcile();
      await outbox().reconcile();
      expect(provider.sent).toHaveLength(sends);
      expect(new Set(provider.sent.map((s) => s.request.collapseKey))).toEqual(new Set([MOBILE_PUSH_COLLAPSE_KEY]));
      expect(new Set(provider.sent.map((s) => s.request.address.provider))).toEqual(new Set(["fcm"]));
    });

  it("dedupes duplicate and reordered hints, and catches up on one missed while down", async () => {
    const device = await enrollFcm();
    const first = ask();
    const second = ask({ requestId: "ask-0002" });
    set(device.enrollmentId, [first, second]);
    const box = outbox();
    await Promise.all([box.reconcile(), box.reconcile(), box.reconcile()]);
    // The same items, reordered and repeated: nothing new is due.
    set(device.enrollmentId, [second, first, second], 2);
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    // A third arrived while the daemon was down (no change event): the next pass finds it.
    clock += 1_000;
    set(device.enrollmentId, [first, second, ask({ requestId: "ask-0003", openedAt: iso(clock) })]);
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(2);
    expect(provider.sent[1]!.fcmData).toMatchObject({ count: "3", badge: "3" });
  });

  it("stays bounded under saturation and alerts once with the whole count", async () => {
    const device = await enrollFcm();
    const many = Array.from({ length: 1_500 }, (_, i) =>
      ask({ requestId: `ask-${String(i).padStart(5, "0")}`, openedAt: iso(T0 - i) }),
    );
    set(device.enrollmentId, many);
    const box = outbox();
    await box.reconcile();
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);
    expect(provider.sent[0]!.fcmData).toMatchObject({ count: "1500", badge: "1500" });
    expect(box.journal().entries).toHaveLength(OUTBOX_MAX_TRACKED_PER_ENROLLMENT);
  });

  for (const [name, answer, errorClass] of [
    ["429", { outcome: "retry", errorClass: "rate-limited", retryAfterMs: 30_000 }, "rate-limited"],
    ["5xx", { outcome: "retry", errorClass: "server" }, "server"],
    ["a timeout", new Error("The operation was aborted due to timeout"), "network"],
  ] as const)
    it(`backs off after ${name} on the shared policy, then sends`, async () => {
      const device = await enrollFcm();
      set(device.enrollmentId, [ask()]);
      provider.answer(answer);
      const box = outbox();
      await box.reconcile();
      expect(health(device.enrollmentId)).toMatchObject({ provider: "fcm", lastErrorClass: errorClass });
      expect(health(device.enrollmentId)?.lastAcceptedAt).toBeUndefined();
      const wait = pushBackoffMs(1, answer instanceof Error ? undefined : answer.retryAfterMs);
      clock += wait - 1;
      await box.reconcile();
      expect(provider.sent).toHaveLength(1);
      clock += 1;
      await box.reconcile();
      expect(provider.sent).toHaveLength(2);
      expect(health(device.enrollmentId)).toMatchObject({ acceptedBy: "fcm", lastErrorClass: errorClass });
    });

  it("reports a relay with no FCM key as provider-not-configured, and keeps it bounded", async () => {
    const device = await enrollFcm();
    set(device.enrollmentId, [ask()]);
    for (let i = 0; i < 50; i++)
      provider.answer({ outcome: "retry", errorClass: "server", reason: "provider-not-configured" });
    const box = outbox();
    await box.reconcile();
    expect(health(device.enrollmentId)).toEqual({
      registered: true,
      provider: "fcm",
      lastErrorClass: "server",
      lastErrorReason: "provider-not-configured",
      lastErrorAt: iso(clock),
    });
    while (clock < T0 + OUTBOX_ENTRY_TTL_MS + 60_000) {
      clock += 30_000;
      await box.reconcile();
    }
    // Retried on the backoff, never past the alert's expiry, then dropped.
    expect(provider.sent.length).toBeGreaterThan(1);
    expect(provider.sent.length).toBeLessThan(20);
    expect(box.journal().entries).toMatchObject([{ state: "expired" }]);
    // A later error without a reason clears the reason.
    clock += 1_000;
    set(device.enrollmentId, [ask({ requestId: "ask-0002", openedAt: iso(clock) })]);
    clock += 3_600_000;
    const after = new FakePushProvider().answer({ outcome: "retry", errorClass: "network" });
    await outbox(undefined, after).reconcile();
    expect(after.sent).toHaveLength(1);
    expect(health(device.enrollmentId)).toMatchObject({ lastErrorClass: "network" });
    expect(health(device.enrollmentId)?.lastErrorReason).toBeUndefined();
  });

  it("keeps the address when FCM refuses the relay's setup, reports it, and recovers once fixed", async () => {
    const device = await enrollFcm();
    set(device.enrollmentId, [ask()]);
    // A sender id mismatch or an unknown project: the relay's fault, not the token's.
    for (let i = 0; i < 3; i++)
      provider.answer({ outcome: "retry", errorClass: "server", reason: "provider-rejected-config" });
    const box = outbox();
    await box.reconcile();
    expect(health(device.enrollmentId)).toEqual({
      registered: true,
      provider: "fcm",
      lastErrorClass: "server",
      lastErrorReason: "provider-rejected-config",
      lastErrorAt: iso(clock),
    });
    expect(addresses.read().get(device.enrollmentId)?.token).toBe(FCM_A);
    // Retried on the backoff, bounded, and the address is never deleted.
    for (let failures = 1; failures <= 3; failures++) {
      clock += pushBackoffMs(failures);
      await box.reconcile();
      expect(addresses.read().has(device.enrollmentId)).toBe(true);
    }
    expect(provider.sent).toHaveLength(4);
    // The operator fixed the relay: the same address is sent to and accepted.
    expect(provider.sent.at(-1)?.request.address.token).toBe(FCM_A);
    expect(health(device.enrollmentId)).toMatchObject({ registered: true, acceptedBy: "fcm" });
    expect(box.journal().entries).toMatchObject([{ state: "sent" }]);
  });

  it("expires an alert it cannot send in time, and never sends it late", async () => {
    const device = await enrollFcm();
    set(device.enrollmentId, [ask()]);
    for (let i = 0; i < 50; i++) provider.answer({ outcome: "retry", errorClass: "server" });
    const box = outbox();
    while (clock < T0 + OUTBOX_ENTRY_TTL_MS + 60_000) {
      await box.reconcile();
      clock += 30_000;
    }
    const sends = provider.sent.length;
    for (const s of provider.sent) expect(Date.parse(s.request.expiresAt)).toBe(T0 + OUTBOX_ENTRY_TTL_MS);
    clock += 3_600_000;
    await box.reconcile();
    expect(provider.sent).toHaveLength(sends);
  });

  it("deletes an UNREGISTERED token's address, and only that token's", async () => {
    const device = await enrollFcm();
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "unregistered" });
    const box = outbox();
    await box.reconcile();
    expect(addresses.read().has(device.enrollmentId)).toBe(false);
    expect(health(device.enrollmentId)).toEqual({
      registered: false,
      lastErrorClass: "unregistered",
      lastErrorAt: iso(clock),
    });
    set(device.enrollmentId, [ask(), ask({ requestId: "ask-0002" })]);
    await box.reconcile();
    expect(provider.sent).toHaveLength(1);

    // A token rotated while the answer was in flight survives the old token's `unregistered`.
    const other = await enrollFcm(FCM_A);
    set(other.enrollmentId, [ask({ requestId: "ask-0010" })]);
    provider.answer({ outcome: "unregistered" });
    await outbox(async (point) => {
      if (point === "sent") await addresses.register(other.enrollmentId, fcm(FCM_B), new Date(clock), () => undefined);
    }).reconcile();
    expect(addresses.read().get(other.enrollmentId)?.token).toBe(FCM_B);
  });

  it("never sends to a token rotated in before handoff, nor to a revoked enrollment", async () => {
    const device = await enrollFcm();
    set(device.enrollmentId, [ask()]);
    // Rotated between the durable enqueue and the send: that alert is withdrawn, not misdirected.
    await outbox(async (point) => {
      if (point === "persisted")
        await addresses.register(device.enrollmentId, fcm(FCM_B), new Date(clock), () => undefined);
    }).reconcile();
    expect(provider.sent).toHaveLength(0);
    // The next item goes to the new token only.
    set(device.enrollmentId, [ask({ requestId: "ask-0002" })]);
    await outbox().reconcile();
    expect(provider.sent.map((s) => s.request.address.token)).toEqual([FCM_B]);
    // Revoked: nothing more, whatever token is on file.
    await credentials.revoke(device.credentialId);
    set(device.enrollmentId, [ask({ requestId: "ask-0003" })]);
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("gives a token no reach of its own: one shared by two enrollments follows each one's authority", async () => {
    // Two enrollments registering the same token (a reinstall, or a copied token) are still two
    // addresses, each sent only what its own enrollment may read, and revoking one stops only it.
    const mine = await enrollFcm(FCM_A);
    const copied = await enrollFcm(FCM_A);
    set(mine.enrollmentId, [ask()]);
    hidden.add("run-hidden");
    set(copied.enrollmentId, [ask({ runId: "run-hidden", requestId: "ask-hidden" })]);
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === mine.enrollmentId)!.revokedAt = iso(clock);
    });
    set(mine.enrollmentId, [ask(), ask({ requestId: "ask-0002" })]);
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("puts no planted secret into FCM data, a request or an ordinary log", async () => {
    const CANARY = [
      "CANARY-RUN-7f3a",
      "CANARY-REQUEST-91bc",
      "CANARY-STEP-22de",
      "CANARY-HOST-88e1.internal.invalid",
      "CANARY-REPO-acme-secret-project",
      "CANARY-ARTIFACT-c4d2",
    ];
    const logs: string[] = [];
    const device = await enrollFcm();
    clock += 1_000;
    set(device.enrollmentId, [
      ask({ runId: CANARY[0]!, requestId: CANARY[1]!, stepRunId: CANARY[2]!, artifactIds: [CANARY[5]!] }),
      gate({ runId: CANARY[4]!, requestId: `${CANARY[3]}-gate`, openedAt: iso(T0 - GATE_ALERT_DELAY_MS) }),
      failure({ runId: `${CANARY[0]}-failed`, openedAt: iso(clock) }),
    ]);
    provider.answer({ outcome: "retry", errorClass: "server" }, new Error(`relay unreachable at ${CANARY[3]}`), {
      outcome: "retry",
      errorClass: "rate-limited",
    });
    const box = new MobileOutbox({
      file: journalFile(),
      registry,
      credentials,
      addresses,
      provider,
      attention: [
        { read: async (principal: Principal) => structuredClone(waiting.get(principal.device!.enrollmentId)!) },
      ],
      allowsRun: async () => true,
      now: () => new Date(clock),
      log: (message) => logs.push(message),
    });
    for (let i = 0; i < 6; i++) {
      await box.reconcile();
      clock += 10 * 60_000;
    }
    expect(provider.sent.length).toBeGreaterThan(1);
    for (const sent of provider.sent) {
      const wire = JSON.stringify(sent);
      for (const secret of CANARY) expect(wire).not.toContain(secret);
      expect(MobilePushFcmDataSchema.parse(sent.fcmData)).toEqual(sent.fcmData);
      expect(Object.keys(sent.fcmData!).sort()).toEqual(["badge", "category", "count", "h", "locKey", "threadId"]);
    }
    // The journal is the daemon's private state, not a log; what is logged names nothing.
    for (const secret of [...CANARY, FCM_A]) expect(JSON.stringify(logs)).not.toContain(secret);
  });
});

describe("a delayed unregistered answer removes only the registration it was about", () => {
  /** A token both APNs and FCM accept as text: 128 hex characters. */
  const SHARED = "c".repeat(128);
  const apnsAt = (token: string, over: Partial<{ environment: "sandbox" | "production"; topic: string }> = {}) =>
    ({ token, environment: "sandbox", topic: "com.example.orrery", ...over }) as PushAddress;

  /** Enroll with `first`, answer the send `unregistered`, and register `second` while it is in flight. */
  async function raced(first: PushAddress, second: PushAddress | undefined) {
    const device = await enroll(first.token, first);
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "unregistered" });
    await outbox(async (point) => {
      // The alert is with the provider; the clock has not moved, so `registeredAt` is the same.
      if (point === "sent" && second)
        await addresses.register(device.enrollmentId, second, new Date(clock), () => undefined);
    }).reconcile();
    expect(provider.sent).toHaveLength(1);
    return { device, stored: addresses.read().get(device.enrollmentId) };
  }

  for (const [name, first, second] of [
    ["APNs, a new token", apnsAt(TOKEN_A), apnsAt(TOKEN_B)],
    ["APNs, the same token registered again", apnsAt(TOKEN_A), apnsAt(TOKEN_A)],
    ["APNs, the same token for another topic", apnsAt(TOKEN_A), apnsAt(TOKEN_A, { topic: "com.example.other" })],
    ["APNs, the same token in another environment", apnsAt(TOKEN_A), apnsAt(TOKEN_A, { environment: "production" })],
    ["APNs to FCM, the same token text", apnsAt(SHARED), fcm(SHARED)],
    ["FCM to APNs, the same token text", fcm(SHARED), apnsAt(SHARED)],
    ["FCM, a new token", fcm(FCM_A), fcm(FCM_B)],
    ["FCM, the same token registered again", fcm(FCM_A), fcm(FCM_A)],
    ["FCM, the same token for another topic", fcm(FCM_A), { ...fcm(FCM_A), topic: "com.example.other" }],
  ] as const)
    it(`keeps the newer registration: ${name}`, async () => {
      const { stored } = await raced(first, second);
      expect(stored).toMatchObject({ ...second, provider: second.provider ?? "apns", generation: 2 });
    });

  for (const [name, address] of [
    ["APNs", apnsAt(TOKEN_A)],
    ["FCM", fcm(FCM_A)],
  ] as const)
    it(`removes the ${name} registration the answer was about`, async () => {
      const { stored } = await raced(address, undefined);
      expect(stored).toBeUndefined();
    });

  const health = (id: string): DevicePushHealth | undefined =>
    readPushHealth(join(dir, "device-push.json"), journalFile()).get(id);

  for (const [name, first, second] of [
    ["APNs", apnsAt(TOKEN_A), apnsAt(TOKEN_B)],
    ["APNs, the same token registered again", apnsAt(TOKEN_A), apnsAt(TOKEN_A)],
    ["FCM", fcm(FCM_A), fcm(FCM_B)],
    ["APNs to FCM", apnsAt(TOKEN_A), fcm(FCM_B)],
  ] as const)
    it(`queues the alert again for the newer registration, and sends it there next pass: ${name}`, async () => {
      const { device } = await raced(first, second);
      const entries = () => outbox().journal().entries;
      // Not lost, not marked: the rejection was about the older registration only.
      expect(entries()).toMatchObject([{ subject: "ask-0001", state: "queued", attempts: 1 }]);
      expect(health(device.enrollmentId)).toEqual({
        registered: true,
        provider: second.provider ?? "apns",
        ...(second.provider === "fcm" ? {} : { environment: "sandbox" }),
      });
      provider.answer({ outcome: "accepted" });
      await outbox().reconcile();
      expect(provider.sent).toHaveLength(2);
      expect(provider.sent[1]!.request.address).toEqual({ ...second, provider: second.provider ?? "apns" });
      expect(provider.sent[1]!.request.template.hint).not.toBe(provider.sent[0]!.request.template.hint);
      expect(entries()).toMatchObject([{ subject: "ask-0001", state: "sent", attempts: 2 }]);
      expect(health(device.enrollmentId)).toMatchObject({ registered: true, lastAcceptedAt: iso(clock) });
      expect(health(device.enrollmentId)?.lastErrorClass).toBeUndefined();
    });

  it("queues only what is unexpired; what expired in flight ends expired and is never sent", async () => {
    const device = await enroll(TOKEN_A, apnsAt(TOKEN_A));
    const older = ask();
    // The older ask was queued an hour before, under a backoff, so it expires while in flight.
    provider.answer({ outcome: "retry", errorClass: "server" }, { outcome: "unregistered" }, { outcome: "accepted" });
    set(device.enrollmentId, [older]);
    await outbox().reconcile();
    clock += OUTBOX_ENTRY_TTL_MS - 1_000;
    const newer = ask({ requestId: "ask-0002", openedAt: iso(clock) });
    set(device.enrollmentId, [older, newer]);
    await outbox(async (point) => {
      if (point !== "sent") return;
      // In flight: the older entry's expiry passes, and a newer registration replaces the address.
      clock += 1_000;
      await addresses.register(device.enrollmentId, apnsAt(TOKEN_B), new Date(clock), () => undefined);
    }).reconcile();
    expect(provider.sent).toHaveLength(2);
    const states = () =>
      Object.fromEntries(
        outbox()
          .journal()
          .entries.map((e) => [e.subject, e.state]),
      );
    expect(states()).toEqual({ "ask-0001": "expired", "ask-0002": "queued" });
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(3);
    expect(provider.sent[2]!.request.address.token).toBe(TOKEN_B);
    expect(provider.sent[2]!.request.expiresAt).toBe(iso(Date.parse(newer.openedAt) + OUTBOX_ENTRY_TTL_MS));
    expect(states()).toEqual({ "ask-0001": "expired", "ask-0002": "sent" });
  });

  it("ends the alert as unregistered when the enrollment was revoked while it was in flight", async () => {
    const device = await enroll(TOKEN_A, apnsAt(TOKEN_A));
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "unregistered" });
    await outbox(async (point) => {
      if (point !== "sent") return;
      await addresses.register(device.enrollmentId, apnsAt(TOKEN_B), new Date(clock), () => undefined);
      await registry.transaction((draft) => {
        draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!.revokedAt = iso(clock);
      });
    }).reconcile();
    expect(outbox().journal().entries).toMatchObject([{ subject: "ask-0001", state: "unregistered" }]);
    expect(outbox().journal().health[device.enrollmentId]).toMatchObject({ lastErrorClass: "unregistered" });
    await outbox().reconcile();
    expect(provider.sent).toHaveLength(1);
  });

  it("withdraws, never resends, after a restart between the removal and the journal write", async () => {
    const device = await enroll(TOKEN_A, apnsAt(TOKEN_A));
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "unregistered" });
    const remove = addresses.removeIfCurrent.bind(addresses);
    addresses.removeIfCurrent = async (...args) => {
      await remove(...args);
      throw new Error("crash");
    };
    await expect(outbox().reconcile()).rejects.toThrow("crash");
    addresses.removeIfCurrent = remove;
    expect(outbox().journal().entries).toMatchObject([{ state: "sending" }]);
    await outbox().reconcile();
    // With no address the entry is withdrawn, and with nothing left to dedupe it is dropped.
    expect(provider.sent).toHaveLength(1);
    expect(outbox().journal().entries).toEqual([]);
  });

  it("keeps a token removed and registered again while the answer was in flight", async () => {
    const device = await enroll();
    set(device.enrollmentId, [ask()]);
    provider.answer({ outcome: "unregistered" });
    await outbox(async (point) => {
      if (point !== "sent") return;
      await removePushAddress(join(dir, "device-push.json"), device.enrollmentId);
      await addresses.register(device.enrollmentId, apnsAt(TOKEN_A), new Date(clock), () => undefined);
    }).reconcile();
    // The removal kept the file's high-water mark, so the same token is a newer generation.
    expect(addresses.read().get(device.enrollmentId)).toMatchObject({ token: TOKEN_A, generation: 2 });
  });

  it("reads a record written before generations as generation 0, and still removes it", async () => {
    const file = join(dir, "device-push.json");
    const legacy = { token: TOKEN_A, environment: "sandbox", topic: "com.example.orrery", registeredAt: iso(T0) };
    await writeFile(file, JSON.stringify({ version: 1, addresses: { "enrollment-legacy": legacy } }));
    const [record] = [...addresses.read().values()];
    expect(record).toEqual({ provider: "apns", ...legacy, generation: 0 });
    // A stale view of it (another generation) removes nothing; the exact one removes it.
    expect(await addresses.removeIfCurrent("enrollment-legacy", { ...record!, generation: 1 })).toBe(false);
    expect(await addresses.removeIfCurrent("enrollment-legacy", record!)).toBe(true);
    // The next registration is newer than anything the file held.
    await addresses.register("enrollment-legacy", apnsAt(TOKEN_A), new Date(T0), () => undefined);
    expect(addresses.read().get("enrollment-legacy")?.generation).toBe(1);
  });
});

describe("an alert that expired before the provider could send it", () => {
  const health = (id: string): DevicePushHealth | undefined =>
    readPushHealth(join(dir, "device-push.json"), journalFile()).get(id);

  for (const [name, address] of [
    ["APNs", undefined],
    ["FCM", fcm(FCM_A)],
  ] as const)
    it(`ends the entries it covered as expired, and keeps the ${name} address with no backoff`, async () => {
      const device = await enroll(address?.token ?? TOKEN_A, address);
      const first = ask();
      set(device.enrollmentId, [first]);
      // A first answer that backs off, so a second item queues before the next send.
      provider.answer({ outcome: "retry", errorClass: "server" }, { outcome: "expired" });
      const box = outbox();
      await box.reconcile();
      clock += 1_000;
      set(device.enrollmentId, [first, ask({ requestId: "ask-0002" })]);
      await box.reconcile();
      expect(provider.sent).toHaveLength(1);
      clock += PUSH_BACKOFF_BASE_MS;
      await box.reconcile();
      expect(provider.sent).toHaveLength(2);
      // The second send carried the earlier entry's expiry and came back expired: that entry ends,
      // the later one is sent again on the next pass, under a new hint, with no backoff.
      await box.reconcile();
      expect(provider.sent).toHaveLength(3);
      expect(provider.sent[1]!.request.expiresAt).toBe(iso(T0 + OUTBOX_ENTRY_TTL_MS));
      expect(provider.sent[2]!.request.expiresAt).toBe(iso(T0 + 1_000 + OUTBOX_ENTRY_TTL_MS));
      expect(provider.sent[2]!.request.template).not.toEqual(provider.sent[1]!.request.template);
      const states = Object.fromEntries(box.journal().entries.map((e) => [e.subject, e.state]));
      expect(states).toEqual({ "ask-0001": "expired", "ask-0002": "sent" });
      expect(addresses.read().has(device.enrollmentId)).toBe(true);
      expect(health(device.enrollmentId)).toMatchObject({ registered: true, lastAcceptedAt: iso(clock) });
    });
});
