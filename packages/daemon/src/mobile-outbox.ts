/**
 * The attention outbox (#475, protocol 2.123; experimental flag `mobile-companion`): decides which
 * enrolled phones should be alerted, remembers what it alerted, and hands each alert to a
 * {@link PushProvider}.
 *
 * **What is alerted.** A reconciler runs when a run changes and on a timer. For each enrollment
 * that is live (not revoked, not expired, its credential live and still holding `mobile.read`)
 * and has a push address, it reads what waits within that enrollment's scope from the same
 * projections the read facade serves `mobile.attention` from, and keeps the items that are
 * pending, in a run the device may read, and due by the desktop's tiers:
 *
 * - a permission ask, at once;
 * - a gate, once it has been pending {@link GATE_ALERT_DELAY_MS};
 * - a failed root run, once, if it failed after the address was registered and within
 *   {@link FAILURE_ALERT_WINDOW_MS}.
 *
 * Each due item is an entry keyed `(enrollmentId, requestId or runId, revision, tier)`, where
 * the revision is when the item opened, so a gate that reopens is a new alert and the same gate
 * is never alerted twice. An entry no longer in that set before it is sent (answered, out of
 * scope, the device revoked) is withdrawn and never sent. One that cannot be sent within
 * {@link OUTBOX_ENTRY_TTL_MS} expires.
 *
 * **Rechecked before it leaves.** After the entries are recorded as `sending`, and so after any
 * earlier device's send in the same pass, everything is read again before the provider is
 * called: the enrollment must still be live with the exact same authority (credential,
 * principal, scope, policy revision, grants) and the exact same address, and each entry must
 * still be due through the device's current principal and not expired. Those reads await the
 * projections and the run authorization, so once they are done the enrollment (revocation,
 * expiry, authority) and the address are checked again, synchronously, with nothing awaited
 * between that check and the provider handoff. What fails is withdrawn or expired, and the count
 * and badge come from that fresh read, never from the plan.
 *
 * **What is sent.** One alert per enrollment per pass, covering every entry still due for it,
 * as one of two fixed templates: `attention-waiting` with the enrollment's current waiting count
 * and a badge of the same number when anything waits on an answer, or `attention-failed`, with no
 * count and a badge of zero, when only a failed run is being announced. Each carries a random hint
 * id. Nothing from an entry is in it. Every alert shares one collapse key, so on the phone a newer
 * alert replaces an older one.
 *
 * **Persist, then send.** The journal (`mobile-outbox.json` in the auth directory, beside the
 * registry; written by the daemon alone, replaced atomically, mode 0600) records an entry as
 * `sending` before the provider is called, and the answer after. A restart before the first
 * write finds nothing and decides again; a restart between the two finds `sending` and sends
 * again, so an alert is delivered at least once, and the shared collapse key makes a repeat
 * replace the first on the phone. It is bounded: a terminal entry is kept only while its item is
 * still due (that is what dedupes it), at most {@link OUTBOX_MAX_TRACKED_PER_ENROLLMENT} due items
 * are tracked per enrollment, and the file holds at most {@link OUTBOX_MAX_ENTRIES} entries.
 *
 * **Providers.** Each address names its push service, APNs or FCM (#1848), and the one
 * configured provider is handed both kinds: the relay sends each to its own service, and a
 * provider that cannot (no key for that service) answers `retry` with `provider-not-configured`,
 * which health reports. There is one journal, one dedupe and one backoff for both.
 *
 * **Provider answers.** `accepted` ends the entries and records the time, and which service
 * accepted, as the device's last accepted send. `retry` (a 429, a 5xx, a network failure) keeps
 * them queued and holds the whole enrollment back by {@link pushBackoffMs}. `expired` (the alert
 * expired before the provider could hand it on) ends the entries it covered as expired and
 * changes nothing else. `unregistered` deletes the address, only if it is still exactly the
 * registration that was sent to (service, topic, token and registration generation), and ends
 * the entries. When a newer registration of a still-live enrollment replaced that one while the
 * alert was in flight, the entries still unexpired are queued again for the newer address instead,
 * and health is left as it was. The device's push health (`devices.list`) is read from this
 * journal.
 */
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { z } from "zod";
import {
  MOBILE_PUSH_COLLAPSE_KEY,
  MobilePushErrorClassSchema,
  MobilePushErrorReasonSchema,
  MobilePushProviderSchema,
  type DevicePushHealth,
} from "@orrery/protocol";
import type { CredentialStore } from "./auth/credentials.js";
import { writePrivateFile } from "./auth/credentials.js";
import type { DeviceRecord, DeviceRegistry } from "./auth/devices.js";
import { holdsMobile, type Principal } from "./auth/principal.js";
import type { MobileAttentionProjection, MobileSourceAttention } from "./mobile-facade.js";
import { PushAddressBook, samePushRegistration, type PushAddressRecord } from "./push/addresses.js";
import { pushBackoffMs } from "./push/backoff.js";
import {
  pushProviderOf,
  type AttentionTemplate,
  type PushAddress,
  type PushProvider,
  type PushSendResult,
} from "./push/provider.js";

export const MOBILE_OUTBOX_FILE = "mobile-outbox.json";
/** A gate is alerted once it has waited this long. */
export const GATE_ALERT_DELAY_MS = 60_000;
/** An entry not sent within this long of being queued is dropped, never sent late. */
export const OUTBOX_ENTRY_TTL_MS = 60 * 60_000;
/** A failed run older than this is not alerted. */
export const FAILURE_ALERT_WINDOW_MS = 24 * 60 * 60_000;
export const OUTBOX_MAX_ENTRIES = 2_000;
/**
 * At most this many due items are tracked per enrollment, the longest due first. More than that
 * still counts in the alert's number; they are tracked as the older ones are answered.
 */
export const OUTBOX_MAX_TRACKED_PER_ENROLLMENT = 100;
/** How often the timer reconciles, for gates coming due and backoffs ending. */
export const OUTBOX_TICK_MS = 5_000;
/** How long a run change waits for more before it reconciles. */
const SETTLE_MS = 200;

export type OutboxTier = "permission" | "gate" | "failure";
const OPEN_STATES = ["queued", "sending"] as const;

const EntrySchema = z.object({
  key: z.string(),
  enrollmentId: z.string(),
  subject: z.string(),
  revision: z.string(),
  tier: z.enum(["permission", "gate", "failure"]),
  state: z.enum(["queued", "sending", "sent", "expired", "withdrawn", "unregistered"]),
  createdAt: z.string(),
  dueAt: z.string(),
  expiresAt: z.string(),
  attempts: z.number().int().nonnegative(),
  hint: z.string().optional(),
  lastAttemptAt: z.string().optional(),
  endedAt: z.string().optional(),
});
export type OutboxEntry = z.infer<typeof EntrySchema>;

const HealthSchema = z.object({
  lastAcceptedAt: z.string().optional(),
  /**
   * The push service that accepted at `lastAcceptedAt` (#1848). A journal written before FCM has
   * none, and only APNs could have accepted then.
   */
  acceptedBy: MobilePushProviderSchema.optional(),
  lastErrorClass: MobilePushErrorClassSchema.optional(),
  /** More about `lastErrorClass`, such as `provider-not-configured`; cleared with it. */
  lastErrorReason: MobilePushErrorReasonSchema.optional(),
  lastErrorAt: z.string().optional(),
  /** Consecutive `retry` answers since the last accepted send. */
  failures: z.number().int().nonnegative(),
  /** No alert is sent to this enrollment before then. */
  backoffUntil: z.string().optional(),
});
export type OutboxHealth = z.infer<typeof HealthSchema>;

const JournalSchema = z.object({
  version: z.literal(1),
  entries: z.array(EntrySchema),
  health: z.record(z.string(), HealthSchema),
});
export type OutboxJournal = z.infer<typeof JournalSchema>;

const empty = (): OutboxJournal => ({ version: 1, entries: [], health: {} });

/** The journal as it is on disk. A missing or unreadable file is an empty journal. */
export function readOutboxJournal(file: string): OutboxJournal {
  try {
    return JournalSchema.parse(JSON.parse(readFileSync(file, "utf8")));
  } catch {
    // Losing the journal costs at most a repeat of an alert that is still due; never a send to
    // anyone the registry does not call live.
    return empty();
  }
}

/** Push health per enrollment, for `devices.list`: the address file and the journal joined. */
export function readPushHealth(addressFile: string, journalFile: string): Map<string, DevicePushHealth> {
  const addresses = new PushAddressBook(addressFile).read();
  const journal = readOutboxJournal(journalFile);
  const out = new Map<string, DevicePushHealth>();
  const ids = new Set([...addresses.keys(), ...Object.keys(journal.health)]);
  for (const id of ids) {
    const address = addresses.get(id);
    const health = journal.health[id];
    out.set(id, {
      registered: address !== undefined,
      ...(address ? { provider: address.provider } : {}),
      ...(address && address.provider === "apns" ? { environment: address.environment } : {}),
      ...(health?.lastAcceptedAt
        ? { lastAcceptedAt: health.lastAcceptedAt, acceptedBy: health.acceptedBy ?? "apns" }
        : {}),
      ...(health?.lastErrorClass ? { lastErrorClass: health.lastErrorClass } : {}),
      ...(health?.lastErrorClass && health.lastErrorReason ? { lastErrorReason: health.lastErrorReason } : {}),
      ...(health?.lastErrorAt ? { lastErrorAt: health.lastErrorAt } : {}),
    });
  }
  return out;
}

/** Where a test may stop a pass, as a crash would: the journal is left as it is at that point. */
export type OutboxBoundary = "planned" | "persisted" | "sent";

/** What a change source must offer: a listener for anything appended to any run. */
export interface OutboxChangeSource {
  subscribe(listener: (event: unknown) => void): () => void;
}

export interface MobileOutboxOptions {
  /** The journal file. */
  file: string;
  registry: DeviceRegistry;
  credentials: CredentialStore;
  addresses: PushAddressBook;
  provider: PushProvider;
  /** What waits, per principal: the read facade's attention projections. */
  attention: readonly MobileAttentionProjection[];
  /** Whether `principal` may read `runId`: checked on every item before it becomes an entry. */
  allowsRun(principal: Principal, runId: string): Promise<boolean>;
  /** Run changes, to reconcile soon after one. Without it only the timer reconciles. */
  changes?: OutboxChangeSource | undefined;
  now?: (() => Date) | undefined;
  tickMs?: number | undefined;
  /** Test seam: called at each boundary of a pass; a throw ends the pass there, like a crash. */
  boundary?: ((point: OutboxBoundary) => void | Promise<void>) | undefined;
  /** Where a failed pass is reported. Never sent anywhere. */
  log?: ((message: string) => void) | undefined;
}

interface Target {
  enrollmentId: string;
  credentialId: string;
  /** The enrollment's authority when this was read: registry record and credential grants. */
  authority: string;
  address: PushAddressRecord;
  waiting: number;
  due: Map<string, Omit<OutboxEntry, "state" | "createdAt" | "expiresAt" | "attempts">>;
}

export class MobileOutbox {
  private readonly now: () => Date;
  private running: Promise<void> | undefined;
  private rerun = false;
  private closed = false;
  private timer: NodeJS.Timeout | undefined;
  private settle: NodeJS.Timeout | undefined;
  private detach: (() => void) | undefined;

  constructor(private readonly opts: MobileOutboxOptions) {
    this.now = opts.now ?? (() => new Date());
  }

  /** Start the timer and listen for run changes. */
  start(): void {
    if (this.closed || this.timer) return;
    this.timer = setInterval(() => this.kick(), this.opts.tickMs ?? OUTBOX_TICK_MS);
    this.timer.unref();
    this.detach = this.opts.changes?.subscribe(() => {
      if (this.settle || this.closed) return;
      this.settle = setTimeout(() => {
        this.settle = undefined;
        this.kick();
      }, SETTLE_MS);
      this.settle.unref();
    });
  }

  async close(): Promise<void> {
    this.closed = true;
    if (this.timer) clearInterval(this.timer);
    if (this.settle) clearTimeout(this.settle);
    this.detach?.();
    await this.running?.catch(() => undefined);
  }

  /** The journal as it is now. */
  journal(): OutboxJournal {
    return readOutboxJournal(this.opts.file);
  }

  /**
   * Reconcile now. One pass at a time: a call while a pass runs asks for one more after it,
   * and resolves when that one ends. A failed pass rejects, and leaves the journal as written.
   */
  reconcile(): Promise<void> {
    if (this.running) {
      this.rerun = true;
      return this.running;
    }
    const run = async () => {
      try {
        do {
          this.rerun = false;
          await this.pass();
        } while (this.rerun && !this.closed);
      } finally {
        this.running = undefined;
      }
    };
    this.running = run();
    return this.running;
  }

  private kick(): void {
    if (this.closed) return;
    this.reconcile().catch((error: unknown) =>
      this.opts.log?.(`mobile outbox: a pass failed: ${(error as Error).message}`),
    );
  }

  // ---------------------------------------------------------------- one pass

  private async pass(): Promise<void> {
    const at = this.now().getTime();
    const iso = new Date(at).toISOString();
    const journal = this.journal();
    const devices = this.opts.registry.read().devices;
    const addresses = this.opts.addresses.read();

    // 1. What is due, per live enrollment with an address. An enrollment whose sources failed
    //    is `unknown`: its entries are left as they are rather than withdrawn.
    const targets = new Map<string, Target>();
    const unknown = new Set<string>();
    for (const device of devices) {
      const address = addresses.get(device.enrollmentId);
      if (!address) continue;
      const principal = this.live(device, at);
      if (!principal) continue;
      try {
        targets.set(device.enrollmentId, await this.target(device, principal, address, at));
      } catch {
        unknown.add(device.enrollmentId);
      }
    }

    // 2. The journal brought to that: open entries withdrawn or expired, new ones queued.
    const end = (entry: OutboxEntry, state: OutboxEntry["state"]) => {
      entry.state = state;
      entry.endedAt = iso;
    };
    const known = new Set(journal.entries.map((e) => e.key));
    for (const entry of journal.entries) {
      if (!isOpen(entry)) continue;
      if (Date.parse(entry.expiresAt) <= at) end(entry, "expired");
      else if (unknown.has(entry.enrollmentId)) continue;
      else if (!targets.get(entry.enrollmentId)?.due.has(entry.key)) end(entry, "withdrawn");
    }
    for (const target of targets.values())
      for (const [key, due] of target.due) {
        if (known.has(key)) continue;
        journal.entries.push({
          ...due,
          state: "queued",
          createdAt: iso,
          expiresAt: new Date(at + OUTBOX_ENTRY_TTL_MS).toISOString(),
          attempts: 0,
        });
      }
    this.bound(journal, targets, unknown, devices);

    await this.opts.boundary?.("planned");
    this.write(journal);

    // 3. One alert per enrollment that has entries waiting and is not backing off.
    for (const planned of targets.values()) {
      const group = journal.entries.filter((e) => e.enrollmentId === planned.enrollmentId && isOpen(e));
      if (group.length === 0) continue;
      const health = (journal.health[planned.enrollmentId] ??= { failures: 0 });
      if (health.backoffUntil && Date.parse(health.backoffUntil) > at) continue;
      const hint = randomBytes(16).toString("base64url");
      for (const entry of group) {
        entry.state = "sending";
        entry.attempts += 1;
        entry.hint = hint;
        entry.lastAttemptAt = iso;
      }
      this.write(journal);
      await this.opts.boundary?.("persisted");

      // Everything once more, right before the alert leaves: the journal write and the sends to
      // earlier devices took time, in which an item may have been answered, moved out of scope or
      // expired, and the enrollment may have been revoked, narrowed or given a new address.
      const read = await this.recheck(planned);
      // The reads above awaited the projections and the run authorization, during which the
      // device may have been revoked, expired or given a new address. So the enrollment and the
      // address are checked once more, synchronously, and from here to the provider handoff
      // nothing is awaited: what is checked is what the alert goes to.
      const sendAt = this.now().getTime();
      const check = read === "unknown" || !read ? read : this.confirm(planned, sendAt) ? read : undefined;
      if (check === "unknown") {
        // The sources could not be read: send nothing, decide again next pass.
        for (const entry of group) {
          entry.state = "queued";
          entry.attempts -= 1;
        }
        this.write(journal);
        continue;
      }
      const sending: OutboxEntry[] = [];
      for (const entry of group) {
        if (!check) end(entry, "withdrawn");
        else if (Date.parse(entry.expiresAt) <= sendAt) end(entry, "expired");
        else if (!check.due.has(entry.key)) end(entry, "withdrawn");
        else sending.push(entry);
      }
      // The badge and the count are the current authorized ones, never the planned ones. With
      // nothing waiting on an answer only a failure is announced, and without a count.
      const template: AttentionTemplate | undefined =
        sending.length === 0
          ? undefined
          : check && check.waiting > 0
            ? { kind: "attention-waiting", waiting: check.waiting, hint }
            : sending.some((e) => e.tier === "failure")
              ? { kind: "attention-failed", hint }
              : undefined;
      if (!check || !template) {
        for (const entry of sending) end(entry, "withdrawn");
        this.write(journal);
        continue;
      }
      const target = check;
      // What was withdrawn or expired here is on disk before the provider sees anything.
      this.write(journal);
      const expiresAt = sending.map((e) => e.expiresAt).sort()[0]!;
      let result: PushSendResult;
      try {
        result = await this.opts.provider.send({
          address: addressOf(target.address),
          template,
          badge: template.kind === "attention-waiting" ? template.waiting : 0,
          collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
          expiresAt,
        });
      } catch {
        result = { outcome: "retry", errorClass: "network" };
      }
      await this.opts.boundary?.("sent");

      const answeredAt = this.now();
      if (result.outcome === "accepted") {
        for (const entry of sending) end(entry, "sent");
        // The last error stays: health says what last went wrong, and when it last went right.
        health.lastAcceptedAt = answeredAt.toISOString();
        // Accepted by this service, which is all it means: not delivered, displayed or seen.
        health.acceptedBy = pushProviderOf(target.address);
        health.failures = 0;
        delete health.backoffUntil;
      } else if (result.outcome === "expired") {
        // The alert expired before it reached the push service: nothing was sent and nothing
        // failed. The entries whose expiry it carried end as expired; any later one is decided
        // again next pass, under a new hint. The address and the backoff are left as they are.
        for (const entry of sending) {
          if (entry.expiresAt <= expiresAt) end(entry, "expired");
          else entry.state = "queued";
        }
      } else if (result.outcome === "retry") {
        for (const entry of sending) entry.state = "queued";
        health.failures += 1;
        health.lastErrorClass = result.errorClass;
        if (result.reason) health.lastErrorReason = result.reason;
        else delete health.lastErrorReason;
        health.lastErrorAt = answeredAt.toISOString();
        health.backoffUntil = new Date(
          answeredAt.getTime() + pushBackoffMs(health.failures, result.retryAfterMs),
        ).toISOString();
      } else {
        // Only the registration this alert went to (service, topic, generation), never a newer
        // one. The address goes first and the journal after: a restart between the two finds the
        // entries `sending`, and the next pass withdraws them (no address) or sends them to the
        // newer registration, never to the one the service rejected.
        const removed = await this.opts.addresses.removeIfCurrent(target.enrollmentId, target.address);
        const at = answeredAt.getTime();
        if (!removed && this.replaced(target, at)) {
          // A newer registration of a still-live enrollment replaced the rejected one while the
          // alert was in flight. The rejection says nothing about it, so the alert is not lost
          // and health is not marked: what is still unexpired is decided again next pass, for the
          // newer address, under a new hint. The backoff is left as it is.
          for (const entry of sending) {
            if (Date.parse(entry.expiresAt) <= at) end(entry, "expired");
            else entry.state = "queued";
          }
        } else {
          for (const entry of sending) end(entry, "unregistered");
          health.failures = 0;
          delete health.backoffUntil;
          health.lastErrorClass = "unregistered";
          delete health.lastErrorReason;
          health.lastErrorAt = answeredAt.toISOString();
        }
      }
      this.write(journal);
    }
  }

  /** The device's principal when it may be alerted now, else `undefined`. */
  private live(device: DeviceRecord, at: number): Principal | undefined {
    if (device.revokedAt || !(Date.parse(device.expiresAt) > at)) return undefined;
    const check = this.opts.credentials.current(device.credentialId);
    if (!check.ok) return undefined;
    const principal = check.principal;
    if (
      principal.id !== device.principal ||
      principal.device?.enrollmentId !== device.enrollmentId ||
      !holdsMobile(principal, "mobile.read")
    )
      return undefined;
    return principal;
  }

  private async target(
    device: DeviceRecord,
    principal: Principal,
    address: PushAddressRecord,
    at: number,
  ): Promise<Target> {
    const items: MobileSourceAttention[] = [];
    let waiting = 0;
    for (const projection of this.opts.attention) {
      const read = await projection.read(principal);
      items.push(...read.items);
      waiting += read.waiting;
    }
    const target: Target = {
      enrollmentId: device.enrollmentId,
      credentialId: device.credentialId,
      authority: authorityOf(device, principal),
      address,
      waiting,
      due: new Map(),
    };
    const due: NonNullable<ReturnType<typeof dueEntry>>[] = [];
    for (const item of items) {
      const entry = dueEntry(device.enrollmentId, item, address, at);
      if (entry && (await this.opts.allowsRun(principal, item.runId))) due.push(entry);
    }
    // Saturation: a stable subset, the longest due first, so the same items stay tracked from
    // one pass to the next and nothing is queued twice.
    due.sort((a, b) => a.dueAt.localeCompare(b.dueAt) || a.key.localeCompare(b.key));
    for (const entry of due.slice(0, OUTBOX_MAX_TRACKED_PER_ENROLLMENT)) target.due.set(entry.key, entry);
    return target;
  }

  /**
   * `planned` read again from current data: the enrollment must still be live with exactly the
   * same authority (credential, principal, scope, policy revision, grants) and exactly the same
   * address, else `undefined`. The items, the due set and the waiting count are read afresh
   * through the device's current principal. `"unknown"` when the sources cannot be read.
   */
  private async recheck(planned: Target): Promise<Target | undefined | "unknown"> {
    const at = this.now().getTime();
    const device = this.opts.registry.read().devices.find((d) => d.enrollmentId === planned.enrollmentId);
    if (!device || device.credentialId !== planned.credentialId) return undefined;
    const principal = this.live(device, at);
    if (!principal || authorityOf(device, principal) !== planned.authority) return undefined;
    const address = this.opts.addresses.read().get(planned.enrollmentId);
    if (!address || !sameAddress(address, planned.address)) return undefined;
    try {
      return await this.target(device, principal, address, at);
    } catch {
      return "unknown";
    }
  }

  /**
   * Whether `planned`'s enrollment is, at `at`, still live with exactly the same authority and
   * exactly the same address. Synchronous on purpose: it is the last check before the provider
   * handoff, after every awaited read, so nothing can change between it and the send.
   */
  private confirm(planned: Target, at: number): boolean {
    const device = this.opts.registry.read().devices.find((d) => d.enrollmentId === planned.enrollmentId);
    if (!device || device.credentialId !== planned.credentialId) return false;
    const principal = this.live(device, at);
    if (!principal || authorityOf(device, principal) !== planned.authority) return false;
    const address = this.opts.addresses.read().get(planned.enrollmentId);
    return address !== undefined && sameAddress(address, planned.address);
  }

  /**
   * Whether `sent`'s enrollment is still live and now has another push registration than the one
   * the alert went to: a newer one that a rejection of the older one says nothing about.
   */
  private replaced(sent: Target, at: number): boolean {
    const device = this.opts.registry.read().devices.find((d) => d.enrollmentId === sent.enrollmentId);
    if (!device || !this.live(device, at)) return false;
    const address = this.opts.addresses.read().get(sent.enrollmentId);
    return address !== undefined && !sameAddress(address, sent.address);
  }

  /** Keep the journal to what dedupes, and to its caps. */
  private bound(
    journal: OutboxJournal,
    targets: Map<string, Target>,
    unknown: Set<string>,
    devices: readonly DeviceRecord[],
  ): void {
    journal.entries = journal.entries.filter(
      (e) => isOpen(e) || unknown.has(e.enrollmentId) || targets.get(e.enrollmentId)?.due.has(e.key) === true,
    );
    if (journal.entries.length > OUTBOX_MAX_ENTRIES) {
      // Terminal entries go first, oldest first; then the oldest waiting ones.
      const order = [...journal.entries].sort(
        (a, b) => Number(isOpen(a)) - Number(isOpen(b)) || a.createdAt.localeCompare(b.createdAt),
      );
      const drop = new Set(order.slice(0, journal.entries.length - OUTBOX_MAX_ENTRIES));
      journal.entries = journal.entries.filter((e) => !drop.has(e));
    }
    const enrolled = new Set(devices.map((d) => d.enrollmentId));
    for (const id of Object.keys(journal.health)) if (!enrolled.has(id)) delete journal.health[id];
  }

  private write(journal: OutboxJournal): void {
    writePrivateFile(this.opts.file, `${JSON.stringify(JournalSchema.parse(journal))}\n`);
  }
}

/** What an enrollment may read, as one comparable string: its registry record and its grants. */
function authorityOf(device: DeviceRecord, principal: Principal): string {
  return JSON.stringify([
    device.enrollmentId,
    device.principal,
    device.credentialId,
    device.policyRevision,
    device.policy,
    device.scope,
    principal.id,
    principal.credentialId ?? null,
    principal.scope,
    [...(principal.mobilePermissions ?? [])].sort(),
  ]);
}

const sameAddress = samePushRegistration;

/** The address a provider is handed: the record's service, token and topic, nothing else of it. */
function addressOf(record: PushAddressRecord): PushAddress {
  return record.provider === "fcm"
    ? { provider: "fcm", token: record.token, topic: record.topic }
    : { provider: "apns", token: record.token, environment: record.environment, topic: record.topic };
}

function isOpen(entry: OutboxEntry): boolean {
  return (OPEN_STATES as readonly string[]).includes(entry.state);
}

/** The entry an attention item makes now, or `undefined` when it is not (yet) alerted. */
function dueEntry(
  enrollmentId: string,
  item: MobileSourceAttention,
  address: PushAddressRecord,
  at: number,
): Omit<OutboxEntry, "state" | "createdAt" | "expiresAt" | "attempts"> | undefined {
  if (item.state !== "pending") return undefined;
  const tier: OutboxTier | undefined =
    item.source === "permission"
      ? "permission"
      : item.source === "gate"
        ? "gate"
        : item.source === "failure"
          ? "failure"
          : undefined;
  if (!tier) return undefined;
  const opened = Date.parse(item.openedAt);
  if (Number.isNaN(opened)) return undefined;
  if (tier === "failure" && (opened < Date.parse(address.registeredAt) || at - opened > FAILURE_ALERT_WINDOW_MS))
    return undefined;
  const dueAt = tier === "gate" ? opened + GATE_ALERT_DELAY_MS : opened;
  if (dueAt > at) return undefined;
  const subject = tier === "failure" ? item.runId : (item.requestId ?? `${item.runId}/${item.stepRunId ?? ""}`);
  const revision = new Date(opened).toISOString();
  const key = createHash("sha256")
    .update(JSON.stringify([enrollmentId, subject, revision, tier]))
    .digest("base64url");
  return { key, enrollmentId, subject, revision, tier, dueAt: new Date(dueAt).toISOString() };
}
