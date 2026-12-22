/**
 * Moving the workspace permission sidecar from its name before the rename to Orrery, once.
 *
 * It holds the rules a person gave agents, denials included, so no process may ever start with
 * fewer of them because it looked under the other name:
 *
 * - the rules are complete under the new name, flushed, before the old file changes. A move cut
 *   short leaves the same rules under both names, and the next start finishes it;
 * - the old name then keeps a *closed* file, not a copy: a copy would go stale with the next
 *   denial saved under the new name. Its `version` is one no release accepts, so a release from
 *   before the rename that is started here again cannot read it, and every such release puts what
 *   an unreadable sidecar might have denied to a person instead of allowing it
 *   (`loadEffectivePermissionPolicy`), and refuses to save to it;
 * - two files that disagree, or a closed file whose rules are gone, are refused rather than guessed at.
 *
 * The caller keeps every other process out of the workspace's store meanwhile. The sidecar's own
 * lock is taken too, which keeps out a writer that has no store open.
 */
import { randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { copyFile, open, readFile, rename, rm } from "node:fs/promises";
import { dirname, join } from "node:path";
import { LEGACY_PERMISSION_POLICY_FILENAME, OrreryError, PERMISSION_POLICY_FILENAME } from "@orrery/core";
import { withPolicyLock } from "./permission-file.js";

/** The closed file's `version`: a string, which every release refuses (all accept only numbers). */
const MOVED = `moved to ${PERMISSION_POLICY_FILENAME}`;
const CLOSED = `${JSON.stringify(
  {
    version: MOVED,
    note: `The saved permission rules are in ${PERMISSION_POLICY_FILENAME}. This file keeps a release from before the rename to Orrery from running without them; see "Renaming from ORCA" in docs/UPDATING.md before going back to one.`, // rename-keep: the section's title
  },
  null,
  2,
)}\n`;

async function read(file: string): Promise<Buffer | undefined> {
  try {
    return await readFile(file);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

function isClosed(bytes: Buffer): boolean {
  try {
    return (JSON.parse(bytes.toString("utf8")) as { version?: unknown } | null)?.version === MOVED;
  } catch {
    return false;
  }
}

async function flush(path: string): Promise<void> {
  const handle = await open(path, "r+");
  try {
    await handle.sync();
  } finally {
    await handle.close();
  }
}

/** Flush the directory's entries. Windows cannot open a directory for that, and orders the renames itself. */
async function flushDirectory(dir: string): Promise<void> {
  if (process.platform === "win32") return;
  const handle = await open(dir, "r");
  try {
    await handle.sync();
  } finally {
    await handle.close();
  }
}

const refused = (message: string, path: string) => new OrreryError("CONFIG_INVALID", message, { path });

/**
 * Whether `configDir` has a sidecar left to move. Throws `CONFIG_INVALID` when the two names
 * cannot be reconciled without a person.
 */
export async function legacySidecarPending(configDir: string): Promise<boolean> {
  const path = join(configDir, PERMISSION_POLICY_FILENAME);
  const legacy = join(configDir, LEGACY_PERMISSION_POLICY_FILENAME);
  const old = await read(legacy);
  if (!old) return false;
  const current = await read(path);
  if (isClosed(old)) {
    if (current) return false;
    throw refused(
      `${path} is missing, and ${legacy} says the saved permission rules were moved there. Restore it, or delete ${legacy} to start with no saved rules.`,
      path,
    );
  }
  if (current && !current.equals(old))
    throw refused(
      `${legacy} and ${path} hold different permission rules, and only the second is read. Copy the rules you want to keep into it and delete ${legacy}, then start again.`,
      legacy,
    );
  return true;
}

/** Move it. A no-op when nothing is left to move. `beforeClose` is for tests: a move cut short. */
export async function moveLegacySidecar(
  configDir: string,
  options: { warn?: (message: string) => void; beforeClose?: () => Promise<void> } = {},
): Promise<void> {
  const path = join(configDir, PERMISSION_POLICY_FILENAME);
  const legacy = join(configDir, LEGACY_PERMISSION_POLICY_FILENAME);
  await withPolicyLock(legacy, { recoverDeadOwner: true }, async (checkOwnership) => {
    if (!(await legacySidecarPending(configDir))) return;
    const tmp = `${path}.${randomUUID()}.tmp`;
    try {
      if (!(await read(path))) {
        await copyFile(legacy, tmp, constants.COPYFILE_EXCL);
        await flush(tmp);
        await checkOwnership();
        await rename(tmp, path);
      }
      await flushDirectory(dirname(path));
      await options.beforeClose?.();
      const handle = await open(tmp, "wx", 0o600);
      try {
        await handle.writeFile(CLOSED);
        await handle.sync();
      } finally {
        await handle.close();
      }
      // Changed since it was copied, by something that takes no lock: refused, both files kept.
      await legacySidecarPending(configDir);
      await checkOwnership();
      await rename(tmp, legacy);
    } finally {
      await rm(tmp, { force: true });
    }
    (options.warn ?? ((message) => void process.stderr.write(`${message}\n`)))(
      `moved the permission rules in ${legacy} to ${path}`,
    );
  });
}
