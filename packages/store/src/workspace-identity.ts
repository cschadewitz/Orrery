/** Owner-controlled identity metadata. Backups include this directory as a unit. */
import { randomUUID } from "node:crypto";
import { lstat, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { withFileLock } from "./file-lock.js";
import { replaceFile } from "./durable-file.js";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
/** Where an identity lives under its root: its lock, the marker published first, and the directory holding `id`. */
export interface IdentityLayout {
  /** What errors call it: "Workspace identity". */
  readonly label: string;
  readonly lock: string;
  readonly marker: string;
  readonly dir: string;
}

const WORKSPACE_IDENTITY: IdentityLayout = {
  label: "Workspace identity",
  lock: ".workspace-identity.lock",
  marker: ".workspace-identified",
  dir: "workspace-identity",
};

const repair = (label: string) =>
  new Error(
    `${label} metadata is damaged; restore a complete backup or explicitly repair it while the daemon is stopped`,
  );

/**
 * Whether `path` is a file (or directory) this user owns that no one else can read or write.
 * POSIX only: on Windows the entry keeps the ACLs of the profile it lives in.
 */
export async function isOwnerOnly(path: string, directory: boolean): Promise<boolean> {
  const info = await lstat(path);
  return (
    (directory ? info.isDirectory() : info.isFile()) &&
    (process.platform === "win32" || ((info.mode & 0o077) === 0 && info.uid === process.getuid?.()))
  );
}

/**
 * The marker is published first: interrupted initialization fails closed. Losing the ID
 * after initialization is distinguishable from a first upgrade. Never remove the marker.
 */
export async function workspaceIdentity(storeDir: string): Promise<string> {
  return ownedIdentity(storeDir, WORKSPACE_IDENTITY);
}

/** Explicit offline clone/repair operation; never called automatically by startup. */
export async function renewWorkspaceIdentity(storeDir: string): Promise<string> {
  return ownedIdentity(storeDir, WORKSPACE_IDENTITY, true);
}

/**
 * A v4 UUID kept under `root` as `layout` says, created on first use and read after. The
 * workspace identity is one; the user-memory home's (#1394) is another, laid out the same way
 * with the same owner-only checks.
 */
export async function ownedIdentity(root: string, layout: IdentityLayout, renew = false): Promise<string> {
  const ownerPath = async (path: string, directory: boolean) => {
    if (!(await isOwnerOnly(path, directory))) throw repair(layout.label);
  };
  await mkdir(root, { recursive: true });
  return withFileLock(join(root, layout.lock), async () => {
    const dir = join(root, layout.dir);
    const marker = join(root, layout.marker);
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
    if (!renew && (identified || exists)) {
      if (!identified || !exists) throw repair(layout.label);
      try {
        await ownerPath(join(dir, "id"), false);
        const id = (await readFile(join(dir, "id"), "utf8")).trim();
        if (!UUID.test(id)) throw repair(layout.label);
        return id;
      } catch {
        throw repair(layout.label);
      }
    }
    if (!identified) await writeFile(marker, "1\n", { flag: "wx", mode: 0o600 });
    if (!exists) await mkdir(dir, { mode: 0o700 });
    const id = randomUUID();
    const tmp = join(dir, `${id}.tmp`);
    await writeFile(tmp, `${id}\n`, { flag: "wx", mode: 0o600 });
    await replaceFile(tmp, join(dir, "id"));
    return id;
  });
}
