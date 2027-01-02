/**
 * Main-process-only durable run intents, encrypted with OS safeStorage. A palette record holds
 * scope, workflow id and retry key; a guided record also holds its reviewed command, every input
 * var (sensitive ones too) and Request text included. No daemon credential is stored. Abandoned
 * records are dropped on write, so the journal holds retained (unresolved) intents only.
 *
 * A second protected file beside it, the launch history (#1019), says which review each guided intent was made
 * from and which reviews already launched work that has ended. It holds review ids and times, never a command.
 * It is separate so the journal keeps the format Orrery 0.8 reads: an older app opens the journal as before and
 * does not know the history is there.
 */
import { createHash, randomUUID } from "node:crypto";
import { closeSync, fsyncSync, mkdirSync, openSync, readFileSync, renameSync, statSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { PROTECTED_STORAGE_CODE, type ProtectedStorageReason, type ProtectedStorageStage } from "../bridge.js";
import type { LaunchReview, RetainedLaunch } from "../configuration-launch-contract.js";
import { canonicalGuidedValue, parseGuidedReview } from "./guided-intent-contract.js";
import { formerTunnelTarget } from "./intent-target.js";
import { LaunchNotSent } from "./launch-not-sent.js";
import { finalRefusal, refusalWords } from "../launch-refusal.js";
import { WorkflowLaunchFence } from "./workflow-launch-fence.js";

export interface IntentScope {
  target: string;
  principalId: string;
  workspaceId: string;
}
export interface IntentRecord extends IntentScope {
  id: string;
  workflowId: string;
  idempotencyKey: string;
  state: "retained" | "abandoned";
  /**
   * Versioned protected submitted command. Palette v1 records deliberately omit it. Its review is kept without
   * `reviewId` and `reviewedAt`, which live in the launch history, so an older app still reads the record.
   */
  guided?: { version: 1; review: LaunchReview; operationId?: string; admissionId?: string };
}
/**
 * Electron safeStorage is injected so tests do not require a desktop keychain. On Linux the
 * journal uses the asynchronous calls when they are there (#1293): the synchronous ones ask
 * the keyring inside the call, so the main process, and with it every window, stops until the
 * unlock prompt is answered. macOS and Windows keep the synchronous calls for now.
 */
export interface IntentEncryption {
  isEncryptionAvailable(): boolean;
  getSelectedStorageBackend?(): string;
  encryptString(value: string): Buffer;
  decryptString(value: Buffer): string;
  isAsyncEncryptionAvailable?(): Promise<boolean>;
  encryptStringAsync?(value: string): Promise<Buffer>;
  decryptStringAsync?(value: Buffer): Promise<{ result: string; shouldReEncrypt: boolean }>;
}
function sameScope(a: IntentScope, b: IntentScope): boolean {
  return a.target === b.target && a.principalId === b.principalId && a.workspaceId === b.workspaceId;
}
/**
 * Why protected storage refused (#857). Electron cannot tell a cancelled unlock prompt from a
 * locked keyring, so both are `keyring-locked`: the Linux backend is a real keyring that did
 * not hand over Orrery's key. `no-keyring` is Linux's `basic_text`, which Orrery never uses.
 */
function storageFix(reason: ProtectedStorageReason, then: string): string {
  switch (reason) {
    // Chromium asks the Linux keyring for Orrery's key once per process and keeps a refusal
    // until the app exits (seen natively on the #857 recut: unlocking the keyring afterwards
    // does not help). So the way on is a restart, not an in-app retry. A fresh Ubuntu session
    // may have no login keyring yet; its prompt then asks to create one instead of unlocking.
    case "keyring-locked":
      return `The system keyring did not give Orrery its encryption key: the keyring is locked or not set up yet, or its prompt was cancelled. Orrery can ask the keyring only once each time it starts, so quit and reopen Orrery, follow the system prompt to create or unlock your keyring, then ${then}.`;
    case "no-keyring":
      return `No supported system keyring (GNOME Keyring or KWallet) is available in this session, and Orrery does not store run intents in plain text. Start or unlock your desktop keyring, then quit and reopen Orrery and ${then}.`;
    case "unavailable":
      return `Restore the OS keychain, then ${then}.`;
  }
}
/**
 * Where the refusal happened, which decides what the screen may claim:
 * - `before-send`: this launch was certainly not sent and no earlier retained intent can be
 *   in the way: the journal was read with none for this work and the new one's write was
 *   refused, or there is no journal at all. The only stage that may say "No run was
 *   submitted" and offer a fresh Retry launch.
 * - `after-send`: the daemon may already hold the launch; its receipt could not be saved.
 * - `unconfirmed`: reading an existing journal failed (submit, recover, resolve, list). An
 *   earlier launch may exist, so nothing is claimed about it and the guidance is recovery-only
 *   until a successful read verifies that no retained launch matches.
 */
function storageMessage(reason: ProtectedStorageReason, stage: ProtectedStorageStage): string {
  if (stage === "before-send")
    return reason === "unavailable"
      ? "Secure run-intent storage is unavailable. No run was submitted; restore the OS keychain before retrying."
      : `Secure run-intent storage is unavailable. No run was submitted. ${storageFix(reason, "launch again")}`;
  if (stage === "after-send")
    return `The launch was sent, but secure run-intent storage refused its receipt. Do not start new work. ${storageFix(reason, "recover the original launch")}`;
  // Reopening or unlocking does not prove the earlier launch is absent, so this stage never
  // points at a new launch. Recovery reads the journal first; only a verified absence (the
  // renderer's verified-new state) says that a new launch is safe.
  return `Secure run-intent storage is unavailable, so Orrery cannot read its retained launches. An earlier launch may still exist; do not start new work. ${storageFix(reason, "recover the original launch. Orrery reads its retained launches first and tells you if a new launch is safe")}`;
}
/**
 * A fail-closed refusal of protected storage. The main process maps it to the `PROTECTED_STORAGE`
 * bridge code with `details.reason` and `details.stage`, so the renderer can tell a refused new
 * launch (retry it) from a launch that may already exist (recover it).
 */
export class ProtectedStorageRefusal extends Error {
  override readonly name = "ProtectedStorageRefusal";
  constructor(
    readonly reason: ProtectedStorageReason,
    readonly stage: ProtectedStorageStage = "unconfirmed",
  ) {
    super(storageMessage(reason, stage));
  }
  /** The same cause, restated for the caller that knows where in the launch it happened. */
  at(stage: ProtectedStorageStage): ProtectedStorageRefusal {
    return new ProtectedStorageRefusal(this.reason, stage);
  }
}
export function isProtectedStorageRefusal(error: unknown): error is ProtectedStorageRefusal {
  return error instanceof ProtectedStorageRefusal;
}
/** The bridge shape of a refusal; anything else is left to the generic mapping. */
export function protectedStorageBridgeError(
  error: unknown,
): { code: typeof PROTECTED_STORAGE_CODE; message: string; details: { reason: string; stage: string } } | undefined {
  if (!isProtectedStorageRefusal(error)) return undefined;
  return {
    code: PROTECTED_STORAGE_CODE,
    message: error.message,
    details: { reason: error.reason, stage: error.stage },
  };
}
const KEYRING_BACKENDS = new Set(["gnome_libsecret", "kwallet", "kwallet5", "kwallet6"]);
/** Thrown inside validation, where the catch replaces it with the "could not be verified" message. */
const invalid = () => new Error("Saved run intents are invalid.");
const receiptMismatch = () =>
  new Error(
    "The retained intent does not match this admission receipt. Recover the original intent; do not submit new work.",
  );
/** The most retained intents, and so the most rows any journal file holds: no write keeps an abandoned one. */
const RETAINED_LIMIT = 1000;
/**
 * The most finished guided launches the launch history names one by one (#1019), newest kept. Older ones are
 * folded into its boundary: every review made at or before the newest forgotten one is refused as too old.
 */
const SETTLED_LIMIT = 100;
/** How far ahead of this computer's clock a review's time may be: the renderer and main read the same clock. */
const CLOCK_SLACK_MS = 60_000;
const alreadyLaunched = () =>
  new Error(
    "This review was already launched and its run has ended. Review the launch again to start new work. No run was submitted.",
  );
const notFresh = () =>
  new Error(
    "Orrery cannot tell whether this review was already launched. Review the launch again to start new work. No run was submitted.",
  );
/**
 * The launch history (#1019), one protected file of rows:
 * - `identity`: the review a retained guided intent was made from.
 * - `settled`: a review whose launch the daemon confirmed ended, so it is never new work again.
 * - `boundary`: the time of the newest review forgotten from `settled`; no review made at or before it is new work.
 */
type HistoryRow =
  | { state: "identity"; intentId: string; reviewId: string; reviewedAt: number }
  | { state: "settled"; reviewId: string; reviewedAt: number }
  | { state: "boundary"; reviewedAt: number };
type ReviewIdentity = { reviewId: string; reviewedAt: number };
/** Where the launch history of the journal at `path` lives. */
export function launchHistoryPath(path: string): string {
  return path.endsWith(".enc") ? `${path.slice(0, -".enc".length)}-history.enc` : `${path}-history`;
}
function identityOf(review: LaunchReview): ReviewIdentity | undefined {
  return review.reviewId === undefined || review.reviewedAt === undefined
    ? undefined
    : { reviewId: review.reviewId, reviewedAt: review.reviewedAt };
}
/** A review as the journal keeps it: without the identity the launch history holds. */
function reviewBody(review: LaunchReview): LaunchReview {
  const { reviewId: _reviewId, reviewedAt: _reviewedAt, ...body } = review;
  return body;
}
function identityFor(history: HistoryRow[], intentId: string): ReviewIdentity | undefined {
  const row = history.find((r) => r.state === "identity" && r.intentId === intentId);
  return row?.state === "identity" ? { reviewId: row.reviewId, reviewedAt: row.reviewedAt } : undefined;
}
/** Why `identity` cannot be new work, or undefined when it can. */
function staleness(history: HistoryRow[], identity: ReviewIdentity): Error | undefined {
  if (identity.reviewedAt > Date.now() + CLOCK_SLACK_MS) return notFresh();
  if (history.some((r) => r.state === "settled" && r.reviewId === identity.reviewId)) return alreadyLaunched();
  const boundary = history.find((r) => r.state === "boundary");
  if (boundary && identity.reviewedAt <= boundary.reviewedAt) return notFresh();
  return undefined;
}
function historyRows(data: unknown): HistoryRow[] {
  if (!Array.isArray(data) || data.length > RETAINED_LIMIT + SETTLED_LIMIT + 1) throw invalid();
  const intents = new Set<string>();
  const reviews = new Set<string>();
  let boundaries = 0;
  const time = (v: unknown) => typeof v === "number" && Number.isSafeInteger(v) && v > 0;
  const id = (v: unknown) => typeof v === "string" && v.length > 0;
  for (const row of data) {
    if (typeof row !== "object" || row === null) throw invalid();
    const keys = Object.keys(row).sort().join();
    if (row.state === "identity") {
      if (keys !== "intentId,reviewId,reviewedAt,state" || !id(row.intentId) || !id(row.reviewId)) throw invalid();
      if (!time(row.reviewedAt) || intents.has(row.intentId)) throw invalid();
      intents.add(row.intentId);
    } else if (row.state === "settled") {
      if (keys !== "reviewId,reviewedAt,state" || !id(row.reviewId) || !time(row.reviewedAt)) throw invalid();
      if (reviews.has(row.reviewId)) throw invalid();
      reviews.add(row.reviewId);
    } else if (row.state === "boundary") {
      if (keys !== "reviewedAt,state" || !time(row.reviewedAt) || ++boundaries > 1) throw invalid();
    } else throw invalid();
  }
  if (reviews.size > SETTLED_LIMIT) throw invalid();
  return data as HistoryRow[];
}
const full = () =>
  new Error(
    `Too many retained run intents (${RETAINED_LIMIT}). No run was submitted; recover or explicitly abandon earlier intents, on the connection that started each, before starting new work.`,
  );
/**
 * Ciphertext prefixes of a Linux key that the keyring handed over. Chromium writes `v11` with
 * the key it keeps in GNOME Keyring or KWallet (and `v12` with one from the secret portal).
 * `v10` is its fixed, publicly known fallback key: what `basic_text` uses, and what the
 * asynchronous API encrypts with after the keyring prompt was cancelled while still reporting
 * itself available (measured on Electron 45, #1293). Anything but a keyring prefix is refused.
 */
const LINUX_KEYRING_PREFIXES = new Set(["v11", "v12"]);
function keyringCiphertext(bytes: Buffer): boolean {
  return LINUX_KEYRING_PREFIXES.has(bytes.subarray(0, 3).toString("latin1"));
}
/** What the key check encrypts. Never written anywhere. */
const KEY_PROBE = "orrery-run-intent-key-check";
/**
 * The encrypted, fsynced journal file under a run-intent store (#357 shares it with recovery
 * intents). Rows are validated by the owner; only `retained` rows are ever written back.
 *
 * Every read-decide-write runs inside `transaction`, one at a time per journal (#1293). With
 * the synchronous cipher each one was a single uninterrupted step, which is what kept
 * "persist before the first network admission" and "exactly one intent per work" true without
 * a lock. Now that a key ask can await, two IPC calls could otherwise interleave between a
 * read and its write and lose or duplicate an intent.
 */
export class ProtectedJournal<T extends { state: string }> {
  private queue: Promise<unknown> = Promise.resolve();
  /** Set once a keyring key was seen in this process; Chromium keeps that key until exit. */
  private keyringKey = false;
  private readonly asynchronous: boolean;
  constructor(
    private readonly path: string,
    private readonly encryption: IntentEncryption,
    /** Parse the decrypted rows or throw; any throw reads as "could not be verified". */
    private readonly validate: (data: unknown) => T[],
    platform: NodeJS.Platform = process.platform,
  ) {
    this.asynchronous =
      platform === "linux" &&
      typeof encryption.isAsyncEncryptionAvailable === "function" &&
      typeof encryption.encryptStringAsync === "function" &&
      typeof encryption.decryptStringAsync === "function";
  }
  /** Run `work` after every earlier transaction on this journal has settled, failed or not. */
  transaction<R>(work: () => Promise<R>): Promise<R> {
    const result = this.queue.then(work);
    this.queue = result.catch(() => undefined);
    return result;
  }
  /** Never falls back: `basic_text` is refused even when Electron reports it as available. */
  private refusal(): ProtectedStorageRefusal {
    const backend = this.encryption.getSelectedStorageBackend?.();
    if (backend === "basic_text") return new ProtectedStorageRefusal("no-keyring");
    if (backend !== undefined && KEYRING_BACKENDS.has(backend)) return new ProtectedStorageRefusal("keyring-locked");
    return new ProtectedStorageRefusal("unavailable");
  }
  private async check(): Promise<void> {
    if (this.encryption.getSelectedStorageBackend?.() === "basic_text") throw this.refusal();
    if (!this.asynchronous) {
      if (!this.encryption.isEncryptionAvailable()) throw this.refusal();
      return;
    }
    if (this.keyringKey) return;
    // The asynchronous ask shows the same keyring prompt, but the main process keeps running
    // while it is up. It does not fail closed on its own: after Cancel it still reports
    // available and encrypts with the fallback key. So the key is checked by what it writes.
    let probe: Buffer;
    try {
      if (!(await this.encryption.isAsyncEncryptionAvailable!())) throw this.refusal();
      probe = await this.encryption.encryptStringAsync!(KEY_PROBE);
    } catch (error) {
      if (isProtectedStorageRefusal(error)) throw error;
      throw this.refusal();
    }
    if (!keyringCiphertext(probe)) throw this.keyringRefusal();
    this.keyringKey = true;
  }
  /** A Linux keyring that did not hand over Orrery's key, whatever the backend name says. */
  private keyringRefusal(): ProtectedStorageRefusal {
    const refusal = this.refusal();
    return refusal.reason === "unavailable" ? new ProtectedStorageRefusal("keyring-locked") : refusal;
  }
  private async encrypt(value: string): Promise<Buffer> {
    if (!this.asynchronous) return this.encryption.encryptString(value);
    const bytes = await this.encryption.encryptStringAsync!(value);
    if (!keyringCiphertext(bytes)) throw this.keyringRefusal();
    return bytes;
  }
  private async decrypt(bytes: Buffer): Promise<string> {
    if (!this.asynchronous) return this.encryption.decryptString(bytes);
    // Orrery only ever writes this journal with a keyring key, so anything else is not its own.
    if (!keyringCiphertext(bytes)) throw invalid();
    return (await this.encryption.decryptStringAsync!(bytes)).result;
  }
  /**
   * `before-send` only when no retained intent can exist: the check refused and there is no
   * journal file at all (nothing was ever retained, so nothing was sent). That is also what a
   * fresh install sees when Launch work first reads retained launches. A refused read of an
   * existing journal stays `unconfirmed` (#857 review): an earlier retained launch may exist
   * and must not be offered again as new.
   */
  async read(): Promise<T[]> {
    try {
      await this.check();
    } catch (error) {
      if (isProtectedStorageRefusal(error) && !this.journalExists()) throw error.at("before-send");
      throw error;
    }
    return this.readChecked();
  }
  /** Read and verified with no existing intent for this work: a refused write was not sent. */
  async writeNewWork(records: T[], beforeCommit?: () => void): Promise<void> {
    try {
      await this.write(records, beforeCommit);
    } catch (error) {
      if (isProtectedStorageRefusal(error)) throw error.at("before-send");
      throw error;
    }
  }
  private journalExists(): boolean {
    try {
      statSync(this.path);
      return true;
    } catch (error) {
      // Anything but a confirmed absence (a permission error, say) is treated as "may exist".
      return (error as NodeJS.ErrnoException).code !== "ENOENT";
    }
  }
  private async readChecked(): Promise<T[]> {
    let bytes: Buffer;
    try {
      bytes = readFileSync(this.path);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw new ProtectedStorageRefusal("unavailable");
    }
    try {
      return this.validate(JSON.parse(await this.decrypt(bytes)));
    } catch {
      throw new Error(
        "Saved run intents could not be verified. No run was submitted; restore the intent journal and matching OS keychain.",
      );
    }
  }
  /** Compacts: an abandoned record is settled and nothing reads it again, so it is not kept.
   * Every other record (retained, or a recovery intent's resolved outcome) is kept, since
   * retry, recovery, reconciliation and finding what started need it. */
  async write(records: T[], beforeCommit?: () => void): Promise<void> {
    await this.check();
    const retained = records.filter((r) => r.state !== "abandoned");
    let bytes: Buffer;
    try {
      bytes = await this.encrypt(JSON.stringify(retained));
    } catch (error) {
      if (isProtectedStorageRefusal(error)) throw error;
      throw this.refusal();
    }
    // The last chance to drop a write whose caller went stale while the key was asked: from
    // here to the rename nothing awaits.
    beforeCommit?.();
    try {
      mkdirSync(dirname(this.path), { recursive: true });
      const temporary = `${this.path}.${randomUUID()}.tmp`;
      const fd = openSync(temporary, "wx", 0o600);
      try {
        writeFileSync(fd, bytes);
        fsyncSync(fd);
      } finally {
        closeSync(fd);
      }
      renameSync(temporary, this.path);
      // Windows does not permit opening directories with node:fs. File flush still precedes rename.
      if (process.platform !== "win32") {
        const dir = openSync(dirname(this.path), "r");
        try {
          fsyncSync(dir);
        } finally {
          closeSync(dir);
        }
      }
    } catch {
      throw new ProtectedStorageRefusal("unavailable");
    }
  }
}

function admissionRows(data: unknown): IntentRecord[] {
  if (!Array.isArray(data) || data.length > RETAINED_LIMIT) throw invalid();
  const ids = new Set<string>();
  for (const row of data) {
    if (
      typeof row !== "object" ||
      row === null ||
      ![
        "id,idempotencyKey,principalId,state,target,workflowId,workspaceId",
        "guided,id,idempotencyKey,principalId,state,target,workflowId,workspaceId",
      ].includes(Object.keys(row).sort().join()) ||
      ![row.id, row.idempotencyKey, row.principalId, row.target, row.workflowId, row.workspaceId].every(
        (v) => typeof v === "string" && v.length > 0,
      ) ||
      !["retained", "abandoned"].includes(row.state) ||
      ids.has(row.id)
    )
      throw invalid();
    if (Object.hasOwn(row, "guided")) {
      const guided = row.guided as IntentRecord["guided"];
      if (
        !guided ||
        guided.version !== 1 ||
        Object.keys(guided).some((key) => !["version", "review", "operationId", "admissionId"].includes(key)) ||
        [guided.operationId, guided.admissionId].some(
          (id) => id !== undefined && (typeof id !== "string" || !id.length),
        )
      )
        throw invalid();
      const review = parseGuidedReview(guided.review);
      if (review.workflowId !== row.workflowId || review.target.workspaceId !== row.workspaceId) throw invalid();
    }
    ids.add(row.id);
  }
  return data as IntentRecord[];
}
/** Why a fresh launch is refused while other work of its workflow is held, with what to abandon (#2595). */
function heldBy(held: IntentRecord): LaunchNotSent {
  return held.guided
    ? new LaunchNotSent(
        "An earlier launch of this workflow is still held because its work may not have ended, so nothing was sent. Find that work in Runs or Plan. Launch again once it has ended, or abandon the earlier launch to start separate work now.",
        { id: held.id, kind: "launch" },
      )
    : new LaunchNotSent(
        "An earlier start of this workflow from the command palette is still held because its run may not have ended, so nothing was sent. Find that run in Runs. Launch again once it has ended, or abandon the earlier start to launch separate work now.",
        { id: held.id, kind: "start" },
      );
}
export class AdmissionIntents {
  /** Palette starts being sent by this process: nothing may settle one while its answer is awaited (#2595). */
  readonly starting = new Map<string, number>();
  private readonly journal: ProtectedJournal<IntentRecord>;
  private readonly launches: ProtectedJournal<HistoryRow>;
  constructor(path: string, encryption: IntentEncryption, platform?: NodeJS.Platform) {
    this.journal = new ProtectedJournal(path, encryption, admissionRows, platform);
    this.launches = new ProtectedJournal(launchHistoryPath(path), encryption, historyRows, platform);
  }
  /**
   * The launch history, with identities kept only for intents the journal still retains. Read and written only
   * inside a transaction of the journal, so the two files are never decided on apart.
   */
  private async history(records: IntentRecord[]): Promise<HistoryRow[]> {
    const retained = new Set(records.filter((r) => r.state === "retained" && r.guided).map((r) => r.id));
    return (await this.launches.read()).filter((r) => r.state !== "identity" || retained.has(r.intentId));
  }
  /** Each public method is one journal transaction: its read, decision and write are never interleaved. */
  private transaction<R>(work: () => Promise<R>): Promise<R> {
    return this.journal.transaction(work);
  }
  private read(): Promise<IntentRecord[]> {
    return this.journal.read();
  }
  private writeNewWork(records: IntentRecord[], beforeCommit?: () => void): Promise<void> {
    return this.journal.writeNewWork(records, beforeCommit);
  }
  private write(records: IntentRecord[]): Promise<void> {
    return this.journal.write(records);
  }
  /**
   * Persist before the first network admission. Repeated clicks/restarts reuse exact intent.
   * `fence` runs inside the transaction, after every earlier one (an abandon above all) has
   * settled and before anything is decided, and again after a new intent is encrypted, just
   * before the file is written: a caller whose decision went stale while it waited throws
   * there, and nothing is retained for it.
   */
  retain(scope: IntentScope, workflowId: string, fence?: () => void): Promise<IntentRecord> {
    return this.transaction(async () => {
      if (
        ![scope.target, scope.principalId, scope.workspaceId, workflowId].every(
          (v) => typeof v === "string" && v.length > 0,
        )
      )
        throw new Error("Verified run-intent scope is unavailable. No run was submitted.");
      const records = await this.read();
      fence?.();
      const existing = records.find(
        (r) => sameScope(r, scope) && r.workflowId === workflowId && r.state === "retained",
      );
      if (existing?.guided)
        throw new Error(
          "This workflow has a retained guided intent. Recover or explicitly abandon that command first.",
        );
      if (existing) return { ...existing };
      // Never silently turn a known unresolved intent into new work after changing authority/target.
      const elsewhere = records.find((r) => r.workflowId === workflowId && r.state === "retained");
      // One an earlier release retained over SSH names no server, so nothing proves it is this one (#2396):
      // it is neither sent nor abandoned from here, only explained.
      if (elsewhere && !elsewhere.guided && formerTunnelTarget(elsewhere.target, scope.target))
        throw new Error(
          "An earlier version of Orrery may have tried to start this workflow and did not record which server it used, so Orrery cannot tell whether it was this one. That start stays held and nothing was sent now. If it did start, its run is in Runs. Other workflows still start.",
        );
      if (elsewhere)
        throw new Error(
          "This workflow has a retained intent on another target or principal. Return to that connection to recover or explicitly abandon it.",
        );
      if (records.filter((r) => r.state === "retained").length >= RETAINED_LIMIT) throw full();
      const record: IntentRecord = {
        ...scope,
        workflowId,
        id: randomUUID(),
        idempotencyKey: randomUUID(),
        state: "retained",
      };
      await this.writeNewWork([...records, record], fence);
      return { ...record };
    });
  }
  list(scope: IntentScope): Promise<Pick<IntentRecord, "id" | "workflowId">[]> {
    return this.transaction(async () =>
      (await this.read())
        .filter((r) => sameScope(r, scope) && r.state === "retained" && !r.guided)
        .map(({ id, workflowId }) => ({ id, workflowId })),
    );
  }
  /** Read the existing protected journal through its normal validation/decryption path.
   * Main-only recovery comparison; no plaintext, key, write or new intent escapes. */
  continuityHash(): Promise<string> {
    return this.transaction(async () =>
      createHash("sha256")
        .update(JSON.stringify(await this.read()))
        .digest("hex"),
    );
  }
  /**
   * As `retain`, with the same `fence`. The intent this review is already retained as is reused, so a retry never
   * becomes new work. Anything else must be a fresh review (#1019): one with an identity that has not launched work
   * that ended, made after the history's boundary. Its identity is written to the launch history before the intent
   * is written to the journal.
   */
  retainGuided(scope: IntentScope, raw: LaunchReview, fence?: () => void): Promise<IntentRecord> {
    return this.transaction(async () => {
      const review = parseGuidedReview(raw);
      if (scope.workspaceId !== review.target.workspaceId || !scope.target || !scope.principalId)
        throw new Error("Verified run-intent scope is unavailable. No run was submitted.");
      const records = await this.read();
      const history = await this.history(records);
      fence?.();
      const identity = identityOf(review);
      const body = reviewBody(review);
      const held = records.find((r) => r.workflowId === review.workflowId && r.state === "retained");
      if (held && !sameScope(held, scope))
        throw new Error("This workflow has a retained intent on another target or principal.");
      const heldIdentity = held && identityFor(history, held.id);
      const sameCommand =
        held?.guided !== undefined &&
        canonicalGuidedValue(reviewBody(held.guided.review)) === canonicalGuidedValue(body);
      // The very review this intent was retained from: a retry, whatever the history says about time.
      if (sameCommand && identity && heldIdentity?.reviewId === identity.reviewId) return structuredClone(held);
      const stale = identity && staleness(history, identity);
      if (stale) throw stale;
      if (held) {
        // Reused only when one side has no identity to tell them apart: that intent's own retry key is resent,
        // so this is never new work.
        if (!sameCommand || (identity && heldIdentity)) throw heldBy(held);
        return structuredClone(held);
      }
      if (!identity) throw notFresh();
      if (records.filter((r) => r.state === "retained").length >= RETAINED_LIMIT) throw full();
      const record: IntentRecord = {
        ...scope,
        workflowId: review.workflowId,
        id: randomUUID(),
        idempotencyKey: randomUUID(),
        state: "retained",
        guided: { version: 1, review: body },
      };
      await this.launches.writeNewWork([...history, { state: "identity", intentId: record.id, ...identity }], fence);
      await this.writeNewWork([...records, record], fence);
      return structuredClone(record);
    });
  }
  /**
   * The retained intent a launch of `raw` would be refused for (#1019): the one for its workflow in this
   * scope that was not made from this review, a palette start included (#2595). `undefined` when there is none,
   * when the held one is this very review (that one is reused), when it belongs to another scope (that one is
   * never touched from here), or when this review is not fresh (`retainGuided` refuses it, so nothing is
   * released for it).
   */
  heldOther(scope: IntentScope, raw: LaunchReview): Promise<IntentRecord | undefined> {
    return this.transaction(async () => {
      const review = parseGuidedReview(raw);
      const identity = identityOf(review);
      if (!identity) return undefined;
      const records = await this.read();
      const history = await this.history(records);
      if (staleness(history, identity)) return undefined;
      const held = records.find((r) => r.workflowId === review.workflowId && r.state === "retained");
      if (!held || !sameScope(held, scope)) return undefined;
      if (identityFor(history, held.id)?.reviewId === identity.reviewId) return undefined;
      return structuredClone(held);
    });
  }
  /**
   * Release a retained intent whose work the daemon confirmed has ended (#1019): its admission resolved to
   * an accepted run, and that run is terminal; or, for a palette start (#2595), its key can no longer admit one.
   * A palette start has no review, so it is only dropped from the journal. A guided intent's review is written to the launch history as settled first, so
   * it is refused if it comes back; then the intent is dropped from the journal. Past SETTLED_LIMIT the oldest
   * settled reviews are folded into the boundary, which refuses them and anything older. Only the very record that
   * was confirmed: if it changed since (a receipt recorded, abandoned or replaced), nothing is released. `fence`
   * runs as in `retain`, before each write.
   */
  settle(scope: IntentScope, confirmed: IntentRecord, fence?: () => void): Promise<void> {
    return this.transaction(async () => {
      const records = await this.read();
      const history = await this.history(records);
      fence?.();
      const record = records.find((r) => r.id === confirmed.id && sameScope(r, scope));
      if (!record || record.state !== "retained" || canonicalGuidedValue(record) !== canonicalGuidedValue(confirmed))
        throw new Error("The retained intent changed. Refresh before starting new work.");
      if (!record.guided) {
        record.state = "abandoned";
        await this.journal.write(records, fence);
        return;
      }
      const identity = identityFor(history, record.id);
      let rows = history.filter((r) => r.state !== "identity" || r.intentId !== record.id);
      if (identity && !rows.some((r) => r.state === "settled" && r.reviewId === identity.reviewId)) {
        rows.push({ state: "settled", ...identity });
        const settled = rows.filter((r) => r.state === "settled");
        const forgotten: HistoryRow[] = settled.slice(0, Math.max(0, settled.length - SETTLED_LIMIT));
        if (forgotten.length) {
          const boundary = Math.max(
            ...forgotten.map((r) => r.reviewedAt),
            ...rows.filter((r) => r.state === "boundary").map((r) => r.reviewedAt),
          );
          rows = [
            ...rows.filter((r) => r.state !== "boundary" && !forgotten.includes(r)),
            { state: "boundary", reviewedAt: boundary },
          ];
        }
      }
      // History first: if the journal write is lost, the intent is still retained and its review already refused.
      await this.launches.write(rows, fence);
      record.state = "abandoned";
      await this.journal.write(records, fence);
    });
  }
  /** A retained guided intent's review, with the identity the launch history holds for it. */
  guidedReview(scope: IntentScope, id: string): Promise<LaunchReview> {
    return this.transaction(async () => {
      const records = await this.read();
      const record = records.find((r) => sameScope(r, scope) && r.id === id && r.state === "retained" && r.guided);
      if (!record) throw new Error("The retained guided intent is unavailable in this authenticated scope.");
      const identity = identityFor(await this.history(records), id);
      return { ...structuredClone(record.guided!.review), ...identity };
    });
  }
  guided(scope: IntentScope, id: string): Promise<IntentRecord> {
    return this.transaction(async () => {
      const record = (await this.read()).find(
        (r) => sameScope(r, scope) && r.id === id && r.state === "retained" && r.guided,
      );
      if (!record) throw new Error("The retained guided intent is unavailable in this authenticated scope.");
      return structuredClone(record);
    });
  }
  guidedList(scope: IntentScope): Promise<RetainedLaunch[]> {
    return this.transaction(async () =>
      (await this.read())
        .filter((r) => sameScope(r, scope) && r.state === "retained" && r.guided)
        .map((r) => ({
          intentId: r.id,
          workflowId: r.workflowId,
          mode: r.guided!.review.command.mode,
          target: { ...r.guided!.review.target },
          ...(r.guided!.operationId ? { operationId: r.guided!.operationId } : {}),
          ...(r.guided!.admissionId ? { admissionId: r.guided!.admissionId } : {}),
        })),
    );
  }
  recordGuidedReceipt(
    scope: IntentScope,
    id: string,
    ids: { operationId?: string; admissionId?: string },
  ): Promise<void> {
    return this.transaction(async () => {
      const records = await this.read();
      const record = records.find((r) => sameScope(r, scope) && r.id === id && r.state === "retained");
      if (!record?.guided) throw receiptMismatch();
      for (const key of ["operationId", "admissionId"] as const) {
        const value = ids[key];
        if (value === undefined) continue;
        if (!value || (record.guided[key] && record.guided[key] !== value)) throw receiptMismatch();
        record.guided[key] = value;
      }
      await this.write(records);
    });
  }
  /** Only after explicit confirmation. Does not cancel or delete the server operation. */
  abandon(scope: IntentScope, id: string): Promise<void> {
    return this.transaction(async () => {
      const records = await this.read();
      const record = records.find((r) => r.id === id && sameScope(r, scope));
      if (!record || record.state !== "retained")
        throw new Error("The retained intent changed. Refresh before abandoning it.");
      record.state = "abandoned";
      await this.write(records);
    });
  }
}

export interface IntentConnection {
  scope: IntentScope;
  /** The captured connection, never a lookup of whichever client is current later. */
  assertCurrent(): void;
  admit(params: {
    workflowId: string;
    idempotencyKey: string;
    expectedScope: { principalId: string; workspaceId: string };
  }): Promise<{
    state: "prepared" | "accepted" | "recoverable-failure";
    operationId: string;
    admissionId: string;
    runId?: string | undefined;
    failure?: { code: string; message: string } | undefined;
  }>;
  /**
   * Whether the daemon confirms that this start admitted nothing and that its key never can (#2595).
   * Anything it cannot prove is `false`.
   */
  neverAdmitted?(record: IntentRecord): Promise<boolean>;
}
export class AdmissionIntentController {
  private generation = 0;
  constructor(
    private readonly journal: AdmissionIntents,
    private readonly connect: () => Promise<IntentConnection>,
    /** Shared with Launch work's submits and with workflow rename and delete (#1378). */
    private readonly fence: WorkflowLaunchFence = new WorkflowLaunchFence(),
  ) {}
  start(workflowId: string): Promise<{ runId: string }> {
    // Counted before the first await, so a rename or delete of the workflow excludes it (#1378).
    return this.fence.launch(workflowId, () => this.startCounted(workflowId));
  }
  private async startCounted(workflowId: string): Promise<{ runId: string }> {
    const generation = this.generation;
    const connection = await this.connect();
    connection.assertCurrent();
    if (generation !== this.generation)
      throw new Error("Run intent changed while connecting. Choose Start again for new work.");
    // An abandon confirmed while this start waited for the journal must not have its intent
    // reused or replaced by a new one: checked in the journal's queue and again after it.
    // The connection is checked there too, so nothing is written for one that changed while
    // the keyring was asked.
    const fence = () => {
      if (generation !== this.generation)
        throw new Error("Run intent changed while connecting. Choose Start again for new work.");
      connection.assertCurrent();
    };
    const intent = await this.journal.retain(connection.scope, workflowId, fence);
    fence();
    const { starting } = this.journal;
    starting.set(intent.id, (starting.get(intent.id) ?? 0) + 1);
    let result: Awaited<ReturnType<IntentConnection["admit"]>>;
    try {
      result = await connection.admit({
        workflowId: intent.workflowId,
        idempotencyKey: intent.idempotencyKey,
        expectedScope: { principalId: intent.principalId, workspaceId: intent.workspaceId },
      });
    } catch (error) {
      if (starting.get(intent.id) === 1) await this.dropRefused(connection, intent, fence);
      throw error;
    } finally {
      const left = starting.get(intent.id)! - 1;
      if (left > 0) starting.set(intent.id, left);
      else starting.delete(intent.id);
    }
    connection.assertCurrent();
    if (generation !== this.generation)
      throw new Error("Run intent changed while admission was pending. Inspect the original run separately.");
    const refusal = finalRefusal(result);
    if (refusal) {
      // Recorded for good, so nothing is left to recover (#2682). Kept, it would only hold the workflow.
      await this.journal.settle(connection.scope, intent, fence).catch(() => undefined);
      throw new Error(refusalWords(refusal));
    }
    if (result.state !== "accepted" || !result.runId)
      throw new Error(
        "Run admission is unresolved. Retry the retained intent, or explicitly abandon it before starting new work.",
      );
    // Do not clear on response: renderer/process loss here must still recover the same intent.
    return { runId: result.runId };
  }
  /**
   * A start the daemon refused before admitting anything (a missing input, say) leaves nothing to recover, so its
   * intent is not kept: kept, it would hold the workflow against every later launch (#2595). Best effort: the
   * refusal is what the person is told, and an intent that could not be dropped is still safe to retry.
   */
  private async dropRefused(connection: IntentConnection, intent: IntentRecord, fence: () => void): Promise<void> {
    try {
      if (!(await connection.neverAdmitted?.(intent))) return;
      await this.journal.settle(connection.scope, intent, fence);
    } catch {
      // Still retained: the next start or launch of this workflow asks again.
    }
  }
  async list(): Promise<Pick<IntentRecord, "id" | "workflowId">[]> {
    const connection = await this.connect();
    connection.assertCurrent();
    return await this.journal.list(connection.scope);
  }
  async abandon(id: string, confirm: () => Promise<boolean>): Promise<{ abandoned: boolean }> {
    const connection = await this.connect();
    connection.assertCurrent();
    if (!(await this.journal.list(connection.scope)).some((r) => r.id === id))
      throw new Error("The retained intent is unavailable in this connection.");
    if (!(await confirm())) return { abandoned: false };
    connection.assertCurrent();
    const current = await this.connect();
    connection.assertCurrent();
    current.assertCurrent();
    if (!sameScope(connection.scope, current.scope))
      throw new Error("The authenticated scope changed. Refresh before abandoning this intent.");
    // Fence every start still waiting for the journal before the abandon is queued behind it.
    this.generation += 1;
    await this.journal.abandon(connection.scope, id);
    return { abandoned: true };
  }
}
