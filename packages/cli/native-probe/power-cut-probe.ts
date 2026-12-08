/**
 * The guest side of the Windows power-cut test (#947), run by `tools/power-cut/run.mjs` inside a
 * Windows Server VM, as the standard user `orrery`, over SSH. Bundled by
 * `packages/app/scripts/build-power-cut-probe.js` beside the packaged first-run boundary, as the
 * desktop app's daemon is. Each command prints one JSON result and exits non-zero on failure.
 *
 * - `prepare <workspace> <expected.json>`, in the first boot: builds an older-format store the
 *   way the app lays one out, and asks for it to be carried forward. That must be refused
 *   (UNDURABLE) with only the two backup slots created, each recording Windows' real BootId.
 *   Records what the store holds (every entry's SHA-256) in `expected.json`.
 * - `workload <expected.json>`, in a later boot (a real cold start of the VM, so a real new
 *   BootId) with the data disk's every write and flush logged by the host: the carryover must
 *   now succeed into slot 1, and the new format's first writes follow it (a new run's file and an
 *   append to an existing one, each flushed, as the store's event log does).
 * - `verify <expected.json>`, once for every state the host replays the data disk to: reads what
 *   survived the cut, checks the invariants #947 lists, then starts the carryover again as the
 *   next Orrery start would, and checks what it did.
 *
 * The invariants after any cut:
 * - S1: the backup the marker names is complete and holds the old store byte for byte; with no
 *   current marker, either such a backup exists as the recovery record, or the old store is
 *   still exactly what it was (the old format intact and in charge).
 * - S2: with the marker lost but the new format's writes (or any change) on disk, a complete
 *   recovery record exists, and the next start either finishes the conversion (store unchanged)
 *   or refuses with INTERRUPTED. It never rewrites a complete backup archive.
 * - S3 (checked in `prepare` and `workload`): a slot is used only after a real restart.
 */
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { open, readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { windowsBoot, windowsDirectory, windowsPrivateChild, windowsStart } from "@orrery/protocol/first-run-fence";
import {
  carryStoreForward,
  readStoreFormat,
  STORE_FORMAT_BACKUP_DIR,
  STORE_FORMAT_BACKUP_MANIFEST,
  STORE_FORMAT_BACKUP_SLOTS,
  STORE_FORMAT_EPOCH,
  STORE_FORMAT_FILE,
  StoreFormatError,
  windowsBootId,
} from "@orrery/store";
import { snapshotStore } from "../../store/src/store-format-carryover.js";
import { readArchive } from "../../store/src/backup-archive.js";
import { STORE_FORMAT_LOCK } from "../../store/src/store-format-lock.js";
import { windowsPrivateCopy } from "../src/store-privacy.js";

/** What `prepare` records and the other commands read: the old store as it was before carryover. */
interface Expected {
  workspace: string;
  store: string;
  prepareBoot: number;
  /** Every store entry (backups, marker and lock files excluded): file → SHA-256, directory/ → "". */
  entries: Record<string, string>;
  slots: string[];
  /** The new format's first writes, made by `workload` after the carryover. */
  written: { created: string; appended: string };
}

const APP_VERSION = "0.0.0-power-cut";
const sha256 = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex");
const print = (value: unknown) => process.stdout.write(JSON.stringify(value) + "\n");
/** Both of Windows' boot identities as the native addon reads them, per boot, for the report. */
const identities = () => {
  const read = <T>(f: () => T) => {
    try {
      return f();
    } catch (error) {
      return String(error);
    }
  };
  return { start: read(windowsStart), bootEnvironment: read(() => windowsBoot().bootId) };
};

/** The store's entries with their digests, as an archive of it lists them. */
async function entriesOf(store: string): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const [path, entry] of await snapshotStore(store))
    out[entry.type === "dir" ? `${path}/` : path] =
      entry.type === "dir" ? "" : sha256(await readFile(join(store, path)));
  return out;
}
const sameEntries = (a: Record<string, string>, b: Record<string, string>) =>
  Object.keys(a).length === Object.keys(b).length && Object.entries(a).every(([k, v]) => b[k] === v);

type SlotState =
  | { kind: "missing" }
  | { kind: "blank"; identity: unknown }
  /** A complete archive: every entry read back with its CRC checked. */
  | {
      kind: "archive";
      manifest: { from: string | undefined; to: string | undefined };
      matchesOld: boolean;
      sha256: string;
    }
  /** Anything else: a partly written archive, say. */
  | { kind: "other"; size: number; sha256: string; error: string };

async function slotState(path: string, expected: Expected): Promise<SlotState> {
  if (!existsSync(path)) return { kind: "missing" };
  const bytes = await readFile(path);
  if (bytes.length <= 4096 && bytes[0] === 0x7b)
    try {
      return { kind: "blank", identity: JSON.parse(bytes.toString("utf8")) };
    } catch (error) {
      return { kind: "other", size: bytes.length, sha256: sha256(bytes), error: String(error) };
    }
  try {
    const listing = await readArchive(path, { keep: [STORE_FORMAT_BACKUP_MANIFEST] });
    const text = listing.texts.get(STORE_FORMAT_BACKUP_MANIFEST);
    if (!text) throw new Error("no manifest");
    const manifest = JSON.parse(text.toString("utf8")) as { from?: string; to?: string };
    listing.entries.delete(STORE_FORMAT_BACKUP_MANIFEST);
    return {
      kind: "archive",
      manifest: { from: manifest.from, to: manifest.to },
      matchesOld: sameEntries(Object.fromEntries(listing.entries), expected.entries),
      sha256: sha256(bytes),
    };
  } catch (error) {
    return { kind: "other", size: bytes.length, sha256: sha256(bytes), error: String(error) };
  }
}

type Marker = { epoch: string; backup?: string | undefined } | undefined;
async function markerState(store: string): Promise<{ marker: Marker; error?: string }> {
  try {
    return { marker: await readStoreFormat(store) };
  } catch (error) {
    return { marker: undefined, error: String(error) };
  }
}

const carry = (store: string, boot: number | undefined) =>
  carryStoreForward(store, {
    appVersion: APP_VERSION,
    privacy: windowsPrivateCopy,
    windowsCarryover: true,
    bootId: () => boot,
  }).then(
    (outcome) => ({ ok: true as const, outcome }),
    (error: unknown) => ({
      ok: false as const,
      reason: error instanceof StoreFormatError ? (error.details as { reason?: string })?.reason : undefined,
      code: (error as { code?: unknown } | null)?.code,
      message: String(error),
      stack: error instanceof Error ? error.stack : undefined,
    }),
  );

/** Like the native NTFS probe's store, laid out the way the app makes one. */
function buildStore(workspace: string): string {
  rmSync(workspace, { recursive: true, force: true });
  windowsPrivateChild(workspace);
  const store = join(workspace, ".orrery");
  windowsPrivateChild(store);
  windowsPrivateChild(join(store, "private-execution"));
  writeFileSync(join(store, "private-execution", "payload"), "opaque");
  mkdirSync(join(store, "runs"));
  // Enough history that the archive spans many clusters and several flushes.
  for (let run = 0; run < 24; run++) {
    const lines: string[] = [];
    for (let seq = 0; seq < 200; seq++)
      lines.push(
        JSON.stringify({
          id: `evt_${run}_${seq}`,
          seq,
          runId: `run_${run}`,
          at: new Date(Date.UTC(2026, 0, 2, 3, 4, seq)).toISOString(),
          type: seq === 0 ? "run.created" : "vars.set",
          payload:
            seq === 0
              ? { workflowId: "review", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} }
              : { vars: { [`line${seq}`]: `line ${seq} of run ${run} `.repeat(8) } },
        }),
      );
    writeFileSync(join(store, "runs", `run_${run}.jsonl`), lines.join("\n") + "\n");
  }
  writeFileSync(join(store, ".workspace-identified"), "1\n");
  return store;
}

/** Which ancestor the first-run boundary refuses, with its security descriptor, then rethrow. */
function diagnose(error: unknown, path: string): never {
  const chain: string[] = [];
  for (let p = path; ;) {
    chain.unshift(p);
    const parent = dirname(p);
    if (parent === p) break;
    p = parent;
  }
  const report = chain.map((p) => {
    if (!existsSync(p)) return { path: p, exists: false };
    let parent = "ok";
    try {
      windowsDirectory(p, "parent");
    } catch (e) {
      parent = String(e);
    }
    let sddl = "unreadable";
    try {
      sddl = execFileSync(
        "powershell.exe",
        ["-NoProfile", "-NonInteractive", "-Command", `(Get-Acl -LiteralPath '${p}').Sddl`],
        {
          encoding: "utf8",
        },
      ).trim();
    } catch {
      // reported as unreadable
    }
    return { path: p, parent, sddl };
  });
  process.stderr.write(JSON.stringify({ report }, null, 2) + "\n");
  throw error;
}

async function prepare(workspace: string, out: string) {
  const failures: string[] = [];
  const boot = windowsBootId();
  if (typeof boot !== "number") throw new Error("Windows BootId could not be read");
  let store: string;
  try {
    store = buildStore(workspace);
  } catch (error) {
    diagnose(error, workspace);
  }
  const slots = STORE_FORMAT_BACKUP_SLOTS.map((name) => join(store, STORE_FORMAT_BACKUP_DIR, name));
  // In the boot that creates the slots, nothing may be carried (S3).
  const first = await carry(store, boot);
  if (first.ok || first.reason !== "UNDURABLE")
    failures.push(`first carry in the slots' own boot: ${JSON.stringify(first)}`);
  if (await readStoreFormat(store)) failures.push("first carry wrote a marker");
  for (const path of slots) {
    const identity = JSON.parse(readFileSync(path, "utf8")) as { createdBoot?: number };
    if (identity.createdBoot !== boot)
      failures.push(`${path}: created in boot ${identity.createdBoot}, expected ${boot}`);
  }
  const expected: Expected = {
    workspace,
    store,
    prepareBoot: boot,
    entries: await entriesOf(store),
    slots,
    written: { created: "runs/run_after_carry.jsonl", appended: "runs/run_0.jsonl" },
  };
  writeFileSync(out, JSON.stringify(expected, null, 2));
  print({
    command: "prepare",
    boot,
    identities: identities(),
    entries: Object.keys(expected.entries).length,
    failures,
  });
  return failures;
}

/** Append-and-flush, as the store's event log writes. */
async function durableAppend(path: string, text: string, flag: "a" | "wx") {
  const handle = await open(path, flag);
  try {
    await handle.write(text);
    await handle.sync();
  } finally {
    await handle.close();
  }
}

async function workload(expected: Expected) {
  const failures: string[] = [];
  const boot = windowsBootId();
  if (typeof boot !== "number" || boot === expected.prepareBoot)
    failures.push(`BootId ${boot} is not a later boot than ${expected.prepareBoot}: the VM did not restart`);
  if (!sameEntries(await entriesOf(expected.store), expected.entries)) failures.push("store changed between boots");
  const started = Date.now();
  const carried = await carry(expected.store, boot);
  const ms = Date.now() - started;
  if (!carried.ok || carried.outcome.status !== "carried" || carried.outcome.backup !== expected.slots[0])
    failures.push(`carry after a real restart: ${JSON.stringify(carried)}`);
  // The new format's first writes.
  const event = (seq: number, runId: string) =>
    JSON.stringify({
      id: `evt_new_${seq}`,
      seq,
      runId,
      at: new Date().toISOString(),
      ...(seq === 0
        ? {
            type: "run.created",
            payload: {
              workflowId: "review",
              workflowVersion: "1",
              workspace: { hostId: "local", cwd: "/w" },
              vars: {},
            },
          }
        : { type: "vars.set", payload: { vars: { afterCarry: true } } }),
    }) + "\n";
  await durableAppend(join(expected.store, expected.written.created), event(0, "run_after_carry"), "wx");
  await durableAppend(join(expected.store, expected.written.appended), event(200, "run_0"), "a");
  print({ command: "workload", boot, identities: identities(), carried, ms, failures });
  return failures;
}

/**
 * The format lock as the cut left it: none, a token from the interrupted start (readable or torn,
 * by its size), an empty directory (a cut between `mkdir` and the token's publication), or
 * anything else. Recorded before and after the next start, for the lock receipt (#947 review).
 */
function lockState(store: string) {
  const lock = join(store, STORE_FORMAT_LOCK);
  if (!existsSync(lock)) return { kind: "none" as const, entries: [] as [string, number][] };
  const entries = readdirSync(lock).map((n): [string, number] => [n, statSync(join(lock, n)).size]);
  const only = entries.length === 1 && /^owner\.\d+\..+\.json$/.test(entries[0]![0]) ? entries[0]! : undefined;
  const kind = !entries.length ? "empty" : !only ? "other" : only[1] > 0 ? "token" : "torn";
  return { kind, entries } as const;
}

async function verify(expected: Expected) {
  const failures: string[] = [];
  /** What a failure leaves for whoever reads the report; never a failure itself. */
  const diagnostics: string[] = [];
  const warnings: string[] = [];
  const store = expected.store;
  const before = await markerState(store);
  if (before.error) failures.push(`marker unreadable: ${before.error}`);
  const slots = await Promise.all(expected.slots.map((path) => slotState(path, expected)));
  const now = existsSync(store) ? await entriesOf(store).catch(() => undefined) : undefined;
  const oldIntact = now !== undefined && sameEntries(now, expected.entries);
  const newWrites = existsSync(join(store, expected.written.created));
  const complete = slots.flatMap((slot, i) => (slot.kind === "archive" ? [{ ...slot, path: expected.slots[i]! }] : []));
  for (const archive of complete)
    if (!archive.matchesOld)
      failures.push(`S1: complete archive ${archive.path} does not hold the old store byte for byte`);
  const recovery = complete.filter(
    (a) => a.matchesOld && a.manifest.from === "unmarked" && a.manifest.to === STORE_FORMAT_EPOCH,
  );
  const marker = before.marker;
  const phase = marker?.epoch === STORE_FORMAT_EPOCH ? "marked" : marker ? "other-marker" : "unmarked";
  if (marker && marker.epoch !== STORE_FORMAT_EPOCH) failures.push(`unexpected marker epoch ${marker.epoch}`);
  if (phase === "marked") {
    // S1: the backup the marker names is complete and is the old store.
    const named = complete.find((a) => a.path === marker!.backup);
    if (!named?.matchesOld)
      failures.push(`S1: the marker names ${marker!.backup}, which is not a complete backup of the old store`);
  } else if (!oldIntact || newWrites) {
    // S1/S2: the store changed with no current marker: only a recovery record makes that safe.
    if (!recovery.length)
      failures.push(
        `S2: the store changed (${newWrites ? "the new format's writes survived" : "old entries differ"}) with no current marker and no complete recovery record`,
      );
  }

  // The next start, as it would run: the carryover again, with this boot's real BootId.
  const boot = windowsBootId();
  const lockBefore = lockState(store);
  const result = await carry(store, boot);
  const lockAfter = lockState(store);
  const after = await markerState(store);
  const slotsAfter = await Promise.all(expected.slots.map((path) => slotState(path, expected)));
  // A complete archive is never rewritten.
  for (const archive of complete) {
    const index = expected.slots.indexOf(archive.path);
    const later = slotsAfter[index]!;
    if (later.kind !== "archive" || later.sha256 !== archive.sha256)
      failures.push(`S2: complete archive ${archive.path} was changed by the next start`);
  }
  let outcome: string;
  if (result.ok) {
    outcome = result.outcome.status;
    if (outcome === "current" && phase !== "marked")
      failures.push(`next start says current, but the marker was ${phase}`);
    if (outcome === "carried") {
      if (phase === "marked") failures.push("next start carried a store that was already marked");
      if (recovery.length && result.outcome.status === "carried" && result.outcome.backup !== recovery[0]!.path)
        failures.push(
          `next start carried into ${result.outcome.backup} although ${recovery[0]!.path} was the recovery record`,
        );
      if (!recovery.length && !oldIntact) failures.push("next start carried a changed store with no recovery record");
    }
    if (after.marker?.epoch !== STORE_FORMAT_EPOCH)
      failures.push(`after the next start the marker is ${JSON.stringify(after.marker)}`);
    else {
      const named = expected.slots.indexOf(after.marker.backup ?? "");
      const archive = slotsAfter[named];
      if (!archive || archive.kind !== "archive" || !archive.matchesOld)
        failures.push(
          `after the next start the marker names ${after.marker.backup}, which is not a complete backup of the old store`,
        );
    }
  } else if (lockBefore.kind === "empty" && result.code === "STORE_LOCK_TIMEOUT") {
    // An empty lock directory says nothing about who made it: it must be refused, not reclaimed,
    // and left exactly as it was, with the store untouched.
    outcome = "refused-empty-lock";
    if (lockAfter.kind !== "empty") failures.push(`the empty format lock became ${lockAfter.kind}`);
    if (JSON.stringify(after.marker) !== JSON.stringify(before.marker))
      failures.push("the marker changed although the start was refused");
  } else {
    outcome = result.reason ?? "error";
    if (result.reason === "INTERRUPTED") {
      if (!recovery.length) failures.push(`INTERRUPTED with no complete recovery record: ${result.message}`);
      if (after.marker) failures.push("INTERRUPTED but a marker was written");
      if (!newWrites && oldIntact) warnings.push("INTERRUPTED although the store is unchanged");
    } else {
      failures.push(`next start failed: ${result.message}`);
      diagnostics.push(`stack: ${result.stack ?? "none"}`);
      // What the backups directory held after the failed start: leftovers of the interrupted one.
      const backups = join(store, STORE_FORMAT_BACKUP_DIR);
      if (existsSync(backups))
        diagnostics.push(
          `format-backups: ${JSON.stringify(
            readdirSync(backups).map((n) => {
              try {
                const info = statSync(join(backups, n));
                return [n, info.isDirectory() ? "dir" : info.size];
              } catch (error) {
                return [n, String((error as NodeJS.ErrnoException).code ?? error)];
              }
            }),
          )}`,
        );
      // What the lock held: its tokens' names and sizes say which holder and boot it records.
      const lock = join(store, STORE_FORMAT_LOCK);
      if (existsSync(lock))
        failures.push(
          `format lock entries: ${JSON.stringify(readdirSync(lock).map((n) => [n, statSync(join(lock, n)).size]))}`,
        );
    }
  }
  if (lockBefore.kind === "empty" && result.ok) failures.push("the next start reclaimed an empty format lock");
  if (result.ok && lockAfter.kind !== "none")
    failures.push(`the next start succeeded but left the format lock ${JSON.stringify(lockAfter.entries)}`);
  print({
    command: "verify",
    identities: identities(),
    ...(diagnostics.length ? { diagnostics } : {}),
    phase,
    lock: { before: lockBefore.kind, entries: lockBefore.entries, after: lockAfter.kind },
    oldIntact,
    newWrites,
    slots: slots.map((s) => (s.kind === "archive" ? `archive(${s.matchesOld ? "old" : "MISMATCH"})` : s.kind)),
    leftovers: existsSync(store) ? readdirSync(store).filter((n) => n.startsWith(`${STORE_FORMAT_FILE}.`)) : [],
    outcome,
    failures,
    warnings,
  });
  return failures;
}

/**
 * The empty-directory case on purpose (#947 review): a cut between `mkdir` and the token's
 * publication is rare in a replay, so it is also made by hand, on the last replayed state. The
 * next start must refuse with STORE_LOCK_TIMEOUT and leave the directory and the store as they
 * were; then the probe, which made it, removes it.
 */
async function emptyLock(expected: Expected) {
  const failures: string[] = [];
  const store = expected.store;
  const lock = join(store, STORE_FORMAT_LOCK);
  if (existsSync(lock)) failures.push(`a format lock is already there: ${JSON.stringify(lockState(store).entries)}`);
  else {
    const before = await markerState(store);
    mkdirSync(lock);
    const started = Date.now();
    const result = await carry(store, windowsBootId());
    const after = lockState(store);
    if (result.ok) failures.push(`the next start reclaimed an empty format lock: ${JSON.stringify(result.outcome)}`);
    else if (result.code !== "STORE_LOCK_TIMEOUT") failures.push(`refused, but not by the lock: ${result.message}`);
    if (after.kind !== "empty") failures.push(`the empty format lock became ${after.kind}`);
    if (JSON.stringify((await markerState(store)).marker) !== JSON.stringify(before.marker))
      failures.push("the marker changed although the start was refused");
    if (after.kind === "empty") rmdirSync(lock);
    print({
      command: "empty-lock",
      outcome: result.ok ? "reclaimed" : (result.code ?? result.reason ?? "error"),
      ms: Date.now() - started,
      failures,
    });
    return failures;
  }
  print({ command: "empty-lock", outcome: "not-run", failures });
  return failures;
}

const elevated = (() => {
  try {
    execFileSync("net", ["session"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
})();
// Orrery's store is a per-user store: the probe proves nothing run elevated.
if (elevated) throw new Error("the power-cut probe must run as a standard user");
const [command, ...args] = process.argv.slice(2);
const load = (path: string) => JSON.parse(readFileSync(path, "utf8")) as Expected;
const failures =
  command === "prepare"
    ? await prepare(args[0]!, args[1]!)
    : command === "workload"
      ? await workload(load(args[0]!))
      : command === "verify"
        ? await verify(load(args[0]!))
        : command === "empty-lock"
          ? await emptyLock(load(args[0]!))
          : (() => {
              throw new Error(
                "usage: power-cut-probe prepare <workspace> <expected.json> | workload <expected.json> | verify <expected.json> | empty-lock <expected.json>",
              );
            })();
process.exitCode = failures.length ? 1 : 0;
