/** Owner-controlled identity metadata. Backups include this directory as a unit. */
import { randomUUID } from "node:crypto";
import { lstat, mkdir, readdir, readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { withFileLock } from "./file-lock.js";
import { createDurable, replaceFile, syncDirectory } from "./durable-file.js";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const repair = () =>
  new Error(
    'Workspace identity metadata is damaged; restore a complete backup or explicitly repair it while the daemon is stopped (docs/daemon-connection.md, "Backup, independent clone and repair")',
  );
async function ownerPath(path: string, directory: boolean): Promise<void> {
  const info = await lstat(path);
  if (
    (directory ? !info.isDirectory() : !info.isFile()) ||
    (process.platform !== "win32" && ((info.mode & 0o077) !== 0 || info.uid !== process.getuid?.()))
  )
    throw repair();
}

/** What an interrupted initialization can leave: a directory or marker not yet renamed into place. */
const STAGED = /^\.workspace-identi(?:ty|fied)\.[0-9a-f-]{36}\.tmp$/;

/**
 * The identity directory is published whole, by one rename, and the marker after it (#2491). So an
 * ended first start leaves either nothing, which the next one starts over, or a complete identity
 * without its marker, which the next one keeps and marks. A marker without an identity therefore
 * still means the ID was lost (or an older release was ended while creating it), and is refused.
 * Never remove the marker.
 */
export async function workspaceIdentity(storeDir: string): Promise<string> {
  return identityOperation(storeDir);
}

/** Explicit offline clone/repair operation; never called automatically by startup. */
export async function renewWorkspaceIdentity(storeDir: string): Promise<string> {
  return identityOperation(storeDir, true);
}
async function identityOperation(storeDir: string, renew = false): Promise<string> {
  await mkdir(storeDir, { recursive: true });
  return withFileLock(join(storeDir, ".workspace-identity.lock"), async () => {
    const dir = join(storeDir, "workspace-identity");
    const marker = join(storeDir, ".workspace-identified");
    let identified = false;
    try {
      await ownerPath(marker, false);
      identified = true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    let exists = false;
    try {
      await ownerPath(dir, true);
      exists = true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    let id: string | undefined;
    if (!renew && (identified || exists)) {
      if (!exists) throw repair();
      try {
        await ownerPath(join(dir, "id"), false);
        id = (await readFile(join(dir, "id"), "utf8")).trim();
      } catch {
        throw repair();
      }
      if (!UUID.test(id)) throw repair();
      if (identified) return id;
    }
    // Under the lock, so whatever is still staged was left by an ended process.
    for (const name of await readdir(storeDir))
      if (STAGED.test(name)) await rm(join(storeDir, name), { recursive: true, force: true });
    if (id === undefined) {
      id = randomUUID();
      if (exists) {
        const tmp = join(dir, `${id}.tmp`);
        await createDurable(tmp, `${id}\n`);
        await replaceFile(tmp, join(dir, "id"));
        await syncDirectory(dir);
      } else {
        const staged = join(storeDir, `.workspace-identity.${id}.tmp`);
        await mkdir(staged, { mode: 0o700 });
        await createDurable(join(staged, "id"), `${id}\n`);
        await syncDirectory(staged);
        await replaceFile(staged, dir);
      }
    }
    if (!identified) {
      await syncDirectory(storeDir);
      const staged = join(storeDir, `.workspace-identified.${randomUUID()}.tmp`);
      await createDurable(staged, "1\n");
      await replaceFile(staged, marker);
      await syncDirectory(storeDir);
    }
    return id;
  });
}
