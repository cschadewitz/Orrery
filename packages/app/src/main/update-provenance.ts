/**
 * Provenance of Windows installers for automatic go-back (#995, incubating `update-go-back`).
 *
 * Go-back reinstalls the version an update replaced, from the copy of its installer that NSIS
 * keeps in the updater's cache. A version and hash first read from that cache prove nothing, so
 * the bytes are bound to a digest recorded earlier, from authenticated metadata:
 *
 * 1. **Pending.** When this app downloads a version from the feed, electron-updater checks the
 *    file against `latest-ARCH.yml` (fetched over HTTPS with the feed's bearer token, from the
 *    host that delivers every update) and, in a signed build, against the publisher. Only after
 *    that check passes, and after this module hashes the verified file again and finds the same
 *    SHA-512, does it record version, arch, SHA-512 and size, with the feed's origin.
 * 2. **Launch receipt.** Right before the old app launches an installer, it hashes the exact
 *    file and records a receipt binding it to that pending provenance. That is launch evidence
 *    only: it shows a launch attempt, not a completed install or which build is running later.
 * 3. **Known-good.** Needs an installation completion record tying the running app to that
 *    launch and digest. Nothing produces one yet (#995 stage 3), so promotion fails closed: the
 *    record stays pending and a failure repairs forward. Only a known-good record can bind a
 *    predecessor installer.
 *
 * A version installed by hand from a downloaded installer has no record, so it never goes back.
 * Nothing here deletes or replaces a known-good record with different bytes, and a record is
 * written atomically (temporary file, fsync, rename), so a crash leaves the old record or the new
 * one, never half of either. Nothing calls this module yet: stage 1 of #995 is inactive.
 */
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { mkdir, open, readFile, readdir, rename, rm, stat } from "node:fs/promises";
import { join } from "node:path";
import { z } from "zod";
import { InstalledIdentitySchema, type InstalledIdentity } from "@orrery/protocol/update-go-back";

/** The directory under `<userData>/update-rollback` that holds the records. */
export const PROVENANCE_DIR = "provenance";

const versionText = z
  .string()
  .min(1)
  .max(64)
  .regex(/^[0-9A-Za-z.+-]+$/);
const arch = z.enum(["x64", "arm64"]);
/** Base64 SHA-512, as `latest-ARCH.yml` carries it. */
const sha512 = z.string().regex(/^[A-Za-z0-9+/]{86}==$/);

export const InstallerProvenanceSchema = z.strictObject({
  version: z.literal(1),
  kind: z.literal("orrery-installer-provenance"),
  appVersion: versionText,
  arch,
  sha512,
  size: z.number().int().positive(),
  /** The feed's origin (no path, no credential): where the authenticated metadata came from. */
  origin: z.url().refine((value) => new URL(value).origin === value, "origin only"),
  /**
   * What the release pipeline says this installer lays down (`orreryInstalledSha512` and `orreryInstalledFiles` in the same
   * authenticated `latest-ARCH.yml` entry): evidence of which build is installed (#995 stage 3).
   */
  installedIdentity: InstalledIdentitySchema,
  state: z.enum(["pending", "known-good"]),
  recordedAt: z.iso.datetime(),
  knownGoodAt: z.iso.datetime().optional(),
});
export type InstallerProvenance = z.infer<typeof InstallerProvenanceSchema>;

/** One verified download, as the update driver saw it. */
export interface VerifiedDownload {
  appVersion: string;
  arch: string;
  /** The SHA-512 the authenticated feed metadata gave for the file. */
  sha512: string;
  /** The installed identity from the same metadata (`feedInstalledIdentity`); a download without it records nothing. */
  installedIdentity?: unknown;
  /** The feed URL the metadata came from; only its origin is kept. */
  feedUrl: string;
  /** The file electron-updater downloaded and verified. */
  file: string;
}

const recordName = (appVersion: string, archName: string): string =>
  `${versionText.parse(appVersion)}-${arch.parse(archName)}.json`;

/** SHA-512 of a file, base64, streamed. */
export async function fileSha512(file: string): Promise<string> {
  const hash = createHash("sha512");
  for await (const chunk of createReadStream(file)) hash.update(chunk as Buffer);
  return hash.digest("base64");
}

async function writeAtomically(dir: string, name: string, text: string, signal?: AbortSignal): Promise<void> {
  await mkdir(dir, { recursive: true });
  const temporary = join(dir, `.${name}.${process.pid}.${Date.now()}.tmp`);
  const handle = await open(temporary, "wx", 0o600);
  try {
    await handle.writeFile(text);
    await handle.sync();
  } finally {
    await handle.close();
  }
  try {
    signal?.throwIfAborted();
    await rename(temporary, join(dir, name));
  } catch (error) {
    await rm(temporary, { force: true });
    throw error;
  }
  // Make the rename itself durable where the platform allows a directory fsync.
  try {
    const directory = await open(dir, "r");
    try {
      await directory.sync();
    } finally {
      await directory.close();
    }
  } catch {
    // Windows cannot open a directory for fsync; NTFS journals the rename.
  }
}

/** The record for `appVersion` and `arch`, or undefined when there is none or it does not parse. */
export async function readProvenance(
  dir: string,
  appVersion: string,
  archName: string,
): Promise<InstallerProvenance | undefined> {
  let text: string;
  try {
    text = await readFile(join(dir, recordName(appVersion, archName)), "utf8");
  } catch {
    return undefined;
  }
  try {
    const record = InstallerProvenanceSchema.parse(JSON.parse(text));
    // The name and the content must agree: a record copied under another version's name binds nothing.
    return record.appVersion === appVersion && record.arch === archName ? record : undefined;
  } catch {
    return undefined;
  }
}

export type RecordOutcome = "recorded" | "unchanged" | "refused";

/**
 * Record a pending provenance after electron-updater verified a download. Refused (nothing
 * written) when the file's own SHA-512 differs from the metadata's, or when a known-good record
 * for the same version and arch names other bytes.
 */
export async function recordVerifiedDownload(
  dir: string,
  download: VerifiedDownload,
  now: () => Date = () => new Date(),
): Promise<RecordOutcome> {
  const parsedArch = arch.safeParse(download.arch);
  const parsedVersion = versionText.safeParse(download.appVersion);
  const identity = InstalledIdentitySchema.safeParse(download.installedIdentity);
  if (!parsedArch.success || !parsedVersion.success || !sha512.safeParse(download.sha512).success || !identity.success)
    return "refused";
  let origin: string;
  try {
    const url = new URL(download.feedUrl);
    if (url.protocol !== "https:" || url.username || url.password) return "refused";
    origin = url.origin;
  } catch {
    return "refused";
  }
  if ((await fileSha512(download.file)) !== download.sha512) return "refused";
  const { size } = await stat(download.file);
  const existing = await readProvenance(dir, download.appVersion, download.arch);
  if (existing?.state === "known-good")
    return existing.sha512 === download.sha512 &&
      existing.size === size &&
      existing.installedIdentity.sha512 === identity.data.sha512 &&
      existing.installedIdentity.files === identity.data.files
      ? "unchanged"
      : "refused";
  const record: InstallerProvenance = {
    version: 1,
    kind: "orrery-installer-provenance",
    appVersion: download.appVersion,
    arch: parsedArch.data,
    sha512: download.sha512,
    size,
    origin,
    installedIdentity: identity.data,
    state: "pending",
    recordedAt: now().toISOString(),
  };
  await writeAtomically(dir, recordName(download.appVersion, download.arch), `${JSON.stringify(record, null, 2)}\n`);
  return "recorded";
}

/** The directory under `<userData>/update-rollback` that holds launch receipts. */
export const LAUNCH_RECEIPTS_DIR = "launch-receipts";
/** The directory under `<userData>/update-rollback` that holds installation completion records. */
export const COMPLETIONS_DIR = "install-completions";

/**
 * **Launch evidence**, not install evidence. Written before the installer starts, so it shows only
 * that this exact file was launched for `appVersion`: not that the install completed, and not
 * that the app running later came from it.
 */
export const LaunchReceiptSchema = z.strictObject({
  version: z.literal(1),
  kind: z.literal("orrery-launch-receipt"),
  /** Names this one launch, so a completion record can say it finished this launch and no other. */
  launchId: z.uuid(),
  /** The version the installer installs. */
  appVersion: versionText,
  arch,
  /** The exact bytes handed to the installer launch: equal to the pending provenance's. */
  sha512,
  size: z.number().int().positive(),
  /** The version that launched it. */
  from: versionText,
  /**
   * The go-back record whose preparation resolved before the updater's deadline (#995): the
   * only evidence that a record was finished before the deadline and before this launch.
   * Absent: no record counts for this launch, however and whenever one was written.
   */
  goBackRecordId: z.uuid().optional(),
  createdAt: z.iso.datetime(),
});
export type LaunchReceipt = z.infer<typeof LaunchReceiptSchema>;

/**
 * Ties a completed installation to one launch: the update supervisor's observation that the
 * exact installer it held open (this launch id, this digest) ran and exited 0
 * (`update-supervisor.ts`, `build/win/orrery-update-supervisor.ps1`). It is the only producer;
 * it is wired into the app only under the `update-go-back` flag, and nothing calls
 * `promoteKnownGood` yet (the probation stage), so no record promotes anything. Version and arch matching the running app never stand in for it, nor does the installed
 * identity (which build is installed, never that this invocation completed). Same-user trust
 * only: a process running as the same Windows user could write this file too.
 */
export const InstallCompletionSchema = z.strictObject({
  version: z.literal(1),
  kind: z.literal("orrery-install-completion"),
  launchId: z.uuid(),
  appVersion: versionText,
  arch,
  sha512,
  size: z.number().int().positive(),
  /** The installer process the supervisor started exited 0; any other exit writes no record. */
  exitCode: z.literal(0),
  /** Written only by the update supervisor (`build/win/orrery-update-supervisor.ps1`). */
  observer: z.literal("update-supervisor-v1"),
  completedAt: z.iso.datetime(),
});
export type InstallCompletion = z.infer<typeof InstallCompletionSchema>;

async function readRecord<T extends { appVersion: string; arch: string }>(
  schema: z.ZodType<T>,
  dir: string,
  appVersion: string,
  archName: string,
): Promise<T | undefined> {
  try {
    const record = schema.parse(JSON.parse(await readFile(join(dir, recordName(appVersion, archName)), "utf8")));
    return record.appVersion === appVersion && record.arch === archName ? record : undefined;
  } catch {
    return undefined;
  }
}

const launchReceiptName = (appVersion: string, archName: string, launchId: string) =>
  `${versionText.parse(appVersion)}-${arch.parse(archName)}.${z.uuid().parse(launchId)}.json`;

/**
 * The launch receipt written under `launchId`, or undefined. Eligibility comes from the id, not
 * from the receipt: only the id the driver handed to the installer before launch (and that a
 * completion record names) selects a receipt. A receipt written late sits under an id no
 * installer was given, so nothing ever selects it.
 */
export async function readLaunchReceipt(
  dir: string,
  appVersion: string,
  archName: string,
  launchId: string,
): Promise<LaunchReceipt | undefined> {
  try {
    const record = LaunchReceiptSchema.parse(
      JSON.parse(await readFile(join(dir, launchReceiptName(appVersion, archName, launchId)), "utf8")),
    );
    return record.appVersion === appVersion && record.arch === archName && record.launchId === launchId
      ? record
      : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Written by the old app right before it launches the installer for `appVersion`: hashes the
 * exact file it is about to run and binds it to that version's pending provenance, under the
 * launch id the driver chose for this launch. Each launch has its own file
 * (`<version>-<arch>.<launchId>.json`), created once and never replaced, so a late write can
 * never overwrite evidence for another launch. Durable (fsync, then rename) before it resolves
 * `"recorded"`; the driver accepts it only if that happens before its deadline. Aborted through
 * `signal` (nothing published) when the deadline passes first. Refused (nothing written) when
 * there is no provenance, the file's bytes are not the provenance's, or the id is malformed or
 * already used. Launch evidence only (see {@link LaunchReceiptSchema}).
 */
export async function recordLaunchReceipt(
  dirs: { provenance: string; launches: string },
  launch: {
    appVersion: string;
    arch: string;
    file: string;
    from: string;
    launchId: string;
    goBackRecordId?: string;
    signal?: AbortSignal;
  },
  now: () => Date = () => new Date(),
): Promise<RecordOutcome | "aborted"> {
  if (!versionText.safeParse(launch.from).success) return "refused";
  if (!z.uuid().safeParse(launch.launchId).success) return "refused";
  if (launch.goBackRecordId !== undefined && !z.uuid().safeParse(launch.goBackRecordId).success) return "refused";
  const provenance = await readProvenance(dirs.provenance, launch.appVersion, launch.arch);
  if (!provenance) return "refused";
  const digest = await fileSha512(launch.file).catch(() => undefined);
  const size = await stat(launch.file).then(
    (info) => info.size,
    () => undefined,
  );
  if (digest !== provenance.sha512 || size !== provenance.size) return "refused";
  const name = launchReceiptName(launch.appVersion, launch.arch, launch.launchId);
  // One receipt per launch id, never replaced.
  if (
    await stat(join(dirs.launches, name)).then(
      () => true,
      () => false,
    )
  )
    return "refused";
  if (launch.signal?.aborted) return "aborted";
  const receipt: LaunchReceipt = {
    version: 1,
    kind: "orrery-launch-receipt",
    launchId: launch.launchId,
    appVersion: provenance.appVersion,
    arch: provenance.arch,
    sha512: digest,
    size,
    from: launch.from,
    ...(launch.goBackRecordId ? { goBackRecordId: launch.goBackRecordId } : {}),
    createdAt: now().toISOString(),
  };
  try {
    await writeAtomically(dirs.launches, name, `${JSON.stringify(receipt, null, 2)}\n`, launch.signal);
  } catch (error) {
    if (launch.signal?.aborted) return "aborted";
    throw error;
  }
  return "recorded";
}

/**
 * Promote the running version's record once it has run healthy here, only when evidence ties
 * the running app to the exact digest. A healthy process with the same version and arch does
 * not show which installer produced it, and a launch receipt shows only a launch attempt. All of
 * these must agree on SHA-512 and size, and the last two on the launch id:
 *
 * - the pending provenance (the authenticated feed metadata the download was verified against);
 * - the launch receipt the old app wrote for the exact file it launched;
 * - the running app's installed identity, equal to the one the same metadata gave (which build
 *   is installed; never proof that an invocation completed);
 * - an installation completion record for that launch ({@link InstallCompletionSchema}).
 *
 * Nothing writes completion records yet, so this fails closed: the record stays pending, the
 * version is no rollback target, and a failure after its update repairs forward. Not wired yet.
 */
export async function promoteKnownGood(
  dirs: { provenance: string; launches: string; completions: string },
  running: {
    appVersion: string;
    arch: string;
    /** `installedIdentity` recomputed over the running app's install directory. */
    installed: InstalledIdentity | undefined;
  },
  now: () => Date = () => new Date(),
): Promise<InstallerProvenance | undefined> {
  const existing = await readProvenance(dirs.provenance, running.appVersion, running.arch);
  if (!existing) return undefined;
  if (existing.state === "known-good") return existing;
  // Which build is installed: the running files must be the release's own.
  if (
    !running.installed ||
    running.installed.sha512 !== existing.installedIdentity.sha512 ||
    running.installed.files !== existing.installedIdentity.files
  )
    return undefined;
  const completion = await readRecord(InstallCompletionSchema, dirs.completions, running.appVersion, running.arch);
  // The completion names the launch id the installer was handed; only that receipt is eligible.
  const launch =
    completion && (await readLaunchReceipt(dirs.launches, running.appVersion, running.arch, completion.launchId));
  if (
    !launch ||
    !completion ||
    launch.sha512 !== existing.sha512 ||
    launch.size !== existing.size ||
    completion.launchId !== launch.launchId ||
    completion.sha512 !== existing.sha512 ||
    completion.size !== existing.size
  )
    return undefined;
  const promoted: InstallerProvenance = { ...existing, state: "known-good", knownGoodAt: now().toISOString() };
  await writeAtomically(
    dirs.provenance,
    recordName(running.appVersion, running.arch),
    `${JSON.stringify(promoted, null, 2)}\n`,
  );
  return promoted;
}

/** The record that may bind a predecessor installer: known-good, for exactly this version and arch. */
export async function knownGoodProvenance(
  dir: string,
  appVersion: string,
  archName: string,
): Promise<InstallerProvenance | undefined> {
  const record = await readProvenance(dir, appVersion, archName);
  return record?.state === "known-good" ? record : undefined;
}

/**
 * Keep the records that can still matter: the running version's (it is the next update's
 * predecessor) and pending ones for versions not yet started. Everything else is removed,
 * best-effort; a record that cannot be removed is harmless.
 */
export async function pruneProvenance(
  dir: string,
  runningVersion: string,
  keep: readonly string[] = [],
): Promise<void> {
  let names: string[];
  try {
    names = await readdir(dir);
  } catch {
    return;
  }
  const kept = new Set([runningVersion, ...keep]);
  for (const name of names) {
    const match = /^(.+)-(x64|arm64)\.json$/.exec(name);
    if (match && kept.has(match[1]!)) continue;
    await rm(join(dir, name), { force: true }).catch(() => undefined);
  }
}
