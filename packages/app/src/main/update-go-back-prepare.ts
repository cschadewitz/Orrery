/**
 * The old app's half of automatic go-back (#995 stage 2, incubating `update-go-back`): before it
 * launches the installer for `to`, keep a verified copy of its own installer and write the go-back
 * record the new app's probation start (stage 3) reads. Design: docs/UPDATING.md, "Automatic
 * go-back after a failed update".
 *
 * Runs after the exact stop and the store handoff, before the installer. Everything here is best
 * effort: whatever fails, the update still installs, just without a go-back. The record grants
 * nothing by itself; stage 3 goes back only with its own positive evidence.
 *
 * - **Exact predecessor.** NSIS leaves a copy of the installer that installed this version in the
 *   updater cache. Its bytes count only if they equal this version's *known-good* provenance
 *   (`update-provenance.ts`); a hash read from the cache is never trusted on its own. The copy is
 *   made into a fresh private directory first, and it is the copy that is hashed, so the cache
 *   changing afterwards cannot change what was checked.
 * - **The state this version leaves** (store epoch, app-state epoch, Electron major), for the new
 *   build's rollback compatibility contract.
 * - **The handoff** (#897): the stopped first-run claim, so stage 3 can check that the journal
 *   holds only that attempt and its own closed probation attempt.
 *
 * Each record lives in its own directory named by a fresh id, written with exclusive create and
 * fsync: nothing ever replaces a record, and nothing here deletes one.
 */
import { randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { copyFile, mkdir, open, rm, stat } from "node:fs/promises";
import { join } from "node:path";
import { z } from "zod";
import { RollbackStateSchema, type RollbackState } from "@orrery/protocol/update-go-back";
import { fileSha512, knownGoodProvenance } from "./update-provenance.js";

/** The directory under `<userData>/update-rollback` that holds one directory per go-back record. */
export const ATTEMPTS_DIR = "attempts";
export const PREDECESSOR_FILE = "predecessor.exe";
export const RECORD_FILE = "record.json";

const versionText = z
  .string()
  .min(1)
  .max(64)
  .regex(/^[0-9A-Za-z.+-]+$/);
const digest = z.string().regex(/^[a-f0-9]{64}$/);

export const GoBackRecordSchema = z.strictObject({
  version: z.literal(1),
  kind: z.literal("orrery-go-back-record"),
  id: z.uuid(),
  /** The version this record can go back to: the one that wrote it. */
  from: versionText,
  /** The version being installed. Only its first start may act on this record. */
  to: versionText,
  arch: z.enum(["x64", "arm64"]),
  /** The private copy's bytes, equal to `from`'s known-good provenance when written. */
  predecessor: z.strictObject({
    sha512: z.string().regex(/^[A-Za-z0-9+/]{86}==$/),
    size: z.number().int().positive(),
  }),
  /** What `from` leaves, for `to`'s rollback compatibility contract. */
  state: RollbackStateSchema,
  /** The first-run reservation the update stopped and handed off (#897). */
  handoff: z.strictObject({ reservationId: z.uuid(), claimHash: digest }),
  createdAt: z.iso.datetime(),
});
export type GoBackRecord = z.infer<typeof GoBackRecordSchema>;

export interface PrepareGoBackInput {
  /** `<userData>/update-rollback`. */
  root: string;
  /** `update-rollback/provenance`. */
  provenanceDir: string;
  /** `%LOCALAPPDATA%\@orreryapp-updater\installer.exe`. */
  cacheInstaller: string;
  from: string;
  to: string;
  arch: string;
  state: RollbackState | undefined;
  handoff: { reservationId: string; claimHash: string } | undefined;
  now?: () => Date;
}

export type PrepareGoBackResult =
  | { outcome: "prepared"; record: GoBackRecord; directory: string }
  | {
      outcome: "skipped";
      reason: "invalid" | "no-handoff" | "no-known-good" | "no-cache-installer" | "mismatch" | "failed";
    };

async function writeExclusive(file: string, text: string): Promise<void> {
  const handle = await open(file, "wx", 0o600);
  try {
    await handle.writeFile(text);
    await handle.sync();
  } finally {
    await handle.close();
  }
}

export async function prepareGoBack(input: PrepareGoBackInput): Promise<PrepareGoBackResult> {
  const from = versionText.safeParse(input.from);
  const to = versionText.safeParse(input.to);
  const state = RollbackStateSchema.safeParse(input.state);
  if (!from.success || !to.success || !state.success || from.data === to.data || !["x64", "arm64"].includes(input.arch))
    return { outcome: "skipped", reason: "invalid" };
  const handoff = z.strictObject({ reservationId: z.uuid(), claimHash: digest }).safeParse(input.handoff);
  if (!handoff.success) return { outcome: "skipped", reason: "no-handoff" };
  const provenance = await knownGoodProvenance(input.provenanceDir, from.data, input.arch);
  if (!provenance) return { outcome: "skipped", reason: "no-known-good" };
  const id = randomUUID();
  const directory = join(input.root, ATTEMPTS_DIR, id);
  const copy = join(directory, PREDECESSOR_FILE);
  try {
    await mkdir(join(input.root, ATTEMPTS_DIR), { recursive: true });
    await mkdir(directory); // fresh: fails if the id were ever reused
    try {
      await copyFile(input.cacheInstaller, copy, constants.COPYFILE_EXCL);
    } catch {
      await rm(directory, { recursive: true, force: true });
      return { outcome: "skipped", reason: "no-cache-installer" };
    }
    // The copy is what gets checked and, later, run: never the cache file.
    const [sha512, { size }] = await Promise.all([fileSha512(copy), stat(copy)]);
    if (sha512 !== provenance.sha512 || size !== provenance.size) {
      await rm(directory, { recursive: true, force: true });
      return { outcome: "skipped", reason: "mismatch" };
    }
    const record: GoBackRecord = {
      version: 1,
      kind: "orrery-go-back-record",
      id,
      from: from.data,
      to: to.data,
      arch: provenance.arch,
      predecessor: { sha512, size },
      state: state.data,
      handoff: handoff.data,
      createdAt: (input.now ?? (() => new Date()))().toISOString(),
    };
    await writeExclusive(join(directory, RECORD_FILE), `${JSON.stringify(record, null, 2)}\n`);
    return { outcome: "prepared", record, directory };
  } catch {
    await rm(directory, { recursive: true, force: true }).catch(() => undefined);
    return { outcome: "skipped", reason: "failed" };
  }
}
