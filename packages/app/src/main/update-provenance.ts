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
 * 2. **Known-good.** The record for the running version is promoted when that version has run
 *    healthy on this machine (its bundled daemon answered a verified hello and admission opened).
 *    Only a known-good record can bind a predecessor installer.
 *
 * A version installed by hand from a downloaded installer has no record, so it never goes back.
 * Nothing here deletes or replaces a known-good record with different bytes, and a record is
 * written atomically (temporary file, fsync, rename), so a crash leaves the old record or the new
 * one, never half of either.
 */
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { mkdir, open, readFile, readdir, rename, rm, stat } from "node:fs/promises";
import { join } from "node:path";
import { z } from "zod";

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

async function writeAtomically(dir: string, name: string, text: string): Promise<void> {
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
  if (!parsedArch.success || !parsedVersion.success || !sha512.safeParse(download.sha512).success) return "refused";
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
    return existing.sha512 === download.sha512 && existing.size === size ? "unchanged" : "refused";
  const record: InstallerProvenance = {
    version: 1,
    kind: "orrery-installer-provenance",
    appVersion: download.appVersion,
    arch: parsedArch.data,
    sha512: download.sha512,
    size,
    origin,
    state: "pending",
    recordedAt: now().toISOString(),
  };
  await writeAtomically(dir, recordName(download.appVersion, download.arch), `${JSON.stringify(record, null, 2)}\n`);
  return "recorded";
}

/**
 * Promote the running version's record once it has run healthy here. Returns the known-good
 * record, or undefined when there was no record to promote (installed by hand, or recorded by
 * a build without this feature).
 */
export async function promoteKnownGood(
  dir: string,
  appVersion: string,
  archName: string,
  now: () => Date = () => new Date(),
): Promise<InstallerProvenance | undefined> {
  const existing = await readProvenance(dir, appVersion, archName);
  if (!existing) return undefined;
  if (existing.state === "known-good") return existing;
  const promoted: InstallerProvenance = { ...existing, state: "known-good", knownGoodAt: now().toISOString() };
  await writeAtomically(dir, recordName(appVersion, archName), `${JSON.stringify(promoted, null, 2)}\n`);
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
