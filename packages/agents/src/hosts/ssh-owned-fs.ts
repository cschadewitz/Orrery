/**
 * Orrery's own `fs/*` I/O on an SSH host over SFTP (#1032), when no identity-bound path is
 * available there: the host has no `python3` for the helper (`ssh-owned-helper.ts`), or its
 * `python3` lacks `dir_fd` or `O_NOFOLLOW`.
 *
 * SFTP (v3, and OpenSSH's extensions) reports no device or inode, so nothing here binds I/O to
 * a file's identity. What it does instead, all on the remote host:
 *
 * - The target and every session root are resolved physically, links followed, with
 *   `REALPATH`, `LSTAT` and `READLINK` (`sftpPhysicalPath`, the same algorithm as the local
 *   `physicalPath`). A path that leaves every root once resolved is refused, and the policy
 *   decides both the path as written and the file it reaches (`acp-session.ts`).
 * - Only an ordinary file is read or written: `LSTAT` before the open, and `FSTAT` on the open
 *   handle, must show a regular file. A new file is opened `CREAT|EXCL`, which follows no link
 *   and fails when anything is already at the name.
 * - Before each effect the path is resolved again and must still reach the same file, and each
 *   directory made for a new file is checked (`LSTAT`: a directory, not a link) before the next
 *   is made in it.
 *
 * This containment is best effort, not proof. What is not covered, and is the stated residual on
 * these hosts only: the open handle is not bound to the checked file or to the root, so a file
 * swapped for another ordinary file (or a directory moved out of the roots) between a check and
 * the effect is not caught. A host with no SFTP subsystem is weaker still: its paths are compared
 * as written. Both are recorded `unbound`, and nothing that needs containment proved may count
 * them as proof (`ownedFsIoProvesTarget` in `@orrery/core`). A request that may have changed
 * the host and got no answer (the connection dropped) is effect-unknown, never no effect: only
 * the server's own refusal shows nothing was made.
 * As on local hosts, a write that failed once it may have changed something is effect-unknown,
 * and a dropped session during an effect is never retried.
 */
import { posix } from "node:path";
import { markHostFileMissing } from "../host.js";
import type { OwnedFsTarget } from "../owned-fs-gate.js";
import { OwnedFsFailedWithoutEffect, OwnedFsNotDispatched } from "../owned-fs-io.js";
import {
  isDirectory,
  isRegularFile,
  isSymlink,
  readOpened,
  SFTP_MAX_LINK_HOPS,
  SftpStatusError,
  SSH_FX_NO_SUCH_FILE,
  SSH_FXF_CREAT,
  SSH_FXF_EXCL,
  SSH_FXF_READ,
  SSH_FXF_WRITE,
  writeAll,
  type SftpClient,
} from "./sftp.js";

/** A path that could not be resolved for a reason other than absence. */
class Unresolvable extends Error {}

const missing = (e: unknown) => e instanceof SftpStatusError && e.status === SSH_FX_NO_SUCH_FILE;

/**
 * `path` as the remote file system resolves it: the part that does not exist yet is appended to
 * the deepest ancestor that does, and a link whose target does not exist yet is followed too.
 * Undefined when it cannot be resolved for any reason but absence.
 */
export async function sftpPhysicalPath(c: SftpClient, path: string): Promise<string | undefined> {
  try {
    return await physical(c, posix.normalize(path), 0);
  } catch (e) {
    if (e instanceof Unresolvable) return undefined;
    throw e;
  }
}

async function physical(c: SftpClient, path: string, hops: number): Promise<string> {
  const rest: string[] = [];
  for (let head = path; ;) {
    try {
      return posix.join(await c.realpath(head), ...rest);
    } catch (e) {
      if (!missing(e)) throw e instanceof SftpStatusError ? new Unresolvable(head, { cause: e }) : e;
    }
    let attrs;
    try {
      attrs = await c.lstat(head);
    } catch (e) {
      if (!missing(e)) throw e instanceof SftpStatusError ? new Unresolvable(head, { cause: e }) : e;
    }
    if (attrs && isSymlink(attrs)) {
      if (hops >= SFTP_MAX_LINK_HOPS) throw new Unresolvable(head);
      const link = await c.readlink(head).catch((e: unknown) => {
        throw e instanceof SftpStatusError ? new Unresolvable(head, { cause: e }) : e;
      });
      // Joined as text, like the caller's path: the target's own `..` is resolved physically.
      const target = posix.isAbsolute(link) ? link : `${posix.dirname(head)}/${link}`;
      return physical(c, rest.length === 0 ? target : `${target}/${rest.join("/")}`, hops + 1);
    }
    if (attrs) throw new Unresolvable(head); // there, yet REALPATH says it is not
    const parent = posix.dirname(head);
    if (parent === head) return posix.join(head, ...rest);
    rest.unshift(posix.basename(head));
    head = parent;
  }
}

/** `resolveOwnedFsTarget` on the remote host. */
export async function sftpOwnedTarget(c: SftpClient, path: string, roots: readonly string[]): Promise<OwnedFsTarget> {
  const io = await sftpPhysicalPath(c, path);
  if (io === undefined) return { ok: false, reason: "unresolvable" };
  for (const root of roots) {
    const physicalRoot = await sftpPhysicalPath(c, root);
    if (physicalRoot === undefined) return { ok: false, reason: "unresolvable" };
    const rel = posix.relative(physicalRoot, io);
    if (rel === "" || (!rel.startsWith("..") && !posix.isAbsolute(rel)))
      return { ok: true, io, asWritten: posix.join(root, rel) };
  }
  return { ok: false, reason: "outside" };
}

/** Read the resolved file `io`: an ordinary file before the open and on the handle. */
export async function sftpOwnedRead(c: SftpClient, io: string, maxBytes?: number): Promise<string> {
  const before = await c.lstat(io).catch((e: unknown) => {
    if (missing(e)) throw markHostFileMissing(e as Error);
    throw e;
  });
  if (!isRegularFile(before))
    throw new OwnedFsNotDispatched("not an ordinary file, or the file changed before it was read");
  const handle = await c.open(io, SSH_FXF_READ).catch((e: unknown) => {
    if (missing(e)) throw new OwnedFsNotDispatched("the file changed before it was read");
    throw e;
  });
  try {
    const attrs = await c.fstat(handle);
    if (!isRegularFile(attrs)) throw new OwnedFsNotDispatched("the file changed before it was read");
    return (await readOpened(c, handle, attrs, maxBytes)).toString("utf8");
  } finally {
    c.close(handle).catch(() => {});
  }
}

/**
 * Write the resolved file `io`. An existing one must be an ordinary file before the open and on
 * the handle, and is truncated only then. A new one is created exclusively, after each missing
 * directory between its nearest existing ancestor and it is made and checked in turn.
 */
export async function sftpOwnedWrite(c: SftpClient, io: string, content: string): Promise<void> {
  const data = Buffer.from(content, "utf8");
  let existing;
  try {
    existing = await c.lstat(io);
  } catch (e) {
    if (!missing(e)) throw new OwnedFsFailedWithoutEffect(e);
  }
  if (existing) {
    if (!isRegularFile(existing))
      throw new OwnedFsNotDispatched("not an ordinary file, or the file changed before it was written");
    const handle = await c.open(io, SSH_FXF_WRITE).catch((e: unknown) => {
      if (missing(e)) throw new OwnedFsNotDispatched("the file changed before it was written");
      throw new OwnedFsFailedWithoutEffect(e);
    });
    let attrs;
    try {
      attrs = await c.fstat(handle);
    } catch (e) {
      c.close(handle).catch(() => {});
      throw new OwnedFsFailedWithoutEffect(e);
    }
    if (!isRegularFile(attrs)) {
      c.close(handle).catch(() => {});
      throw new OwnedFsNotDispatched("the file changed before it was written");
    }
    // From here on the file may change: no failure is "no effect". SFTP v3 has no truncate on a
    // handle, so the content is written from the start and the end trimmed with FSETSTAT size.
    await finishWrite(c, handle, data, true);
    return;
  }
  await createNew(c, io, data);
}

/**
 * A request that may have changed the host and got no answer from the server: thrown as a plain
 * error, which the caller reports as an unknown effect, never as no effect.
 */
const lost = (e: unknown): Error =>
  e instanceof Error && !(e instanceof OwnedFsFailedWithoutEffect) && !(e instanceof OwnedFsNotDispatched)
    ? e
    : new Error("the request's reply was lost; its effect is unknown", { cause: e });

async function createNew(c: SftpClient, io: string, data: Buffer): Promise<void> {
  // The nearest existing ancestor, which must be a directory, and the names to make below it.
  const names: string[] = [];
  let anchor = posix.dirname(io);
  for (;;) {
    let attrs;
    try {
      attrs = await c.lstat(anchor);
    } catch (e) {
      if (!missing(e)) throw new OwnedFsFailedWithoutEffect(e);
    }
    if (attrs) {
      if (!isDirectory(attrs)) throw new OwnedFsNotDispatched("the directory changed before the file was created");
      break;
    }
    const parent = posix.dirname(anchor);
    if (parent === anchor) throw new OwnedFsNotDispatched("the directory changed before the file was created");
    names.unshift(posix.basename(anchor));
    anchor = parent;
  }
  let made = false;
  const refuse = (reason: string): never => {
    if (made) throw new Error(`${reason}, after a directory was made for it`);
    throw new OwnedFsNotDispatched(reason);
  };
  let dir = anchor;
  for (const name of names) {
    const next = posix.join(dir, name);
    // The directory it goes in is still a directory reached by its own physical path.
    const here = await c.lstat(dir).catch(() => undefined);
    if (!here || !isDirectory(here) || (await sftpPhysicalPath(c, dir)) !== dir)
      refuse("the directory changed before the file was created");
    try {
      await c.mkdir(next);
    } catch (e) {
      // Only the server's own answer says the directory was not made: a reply lost to the
      // connection may follow a directory that was made, so the effect is unknown.
      if (made || !(e instanceof SftpStatusError)) throw lost(e);
      const there = await c.lstat(next).catch(() => undefined);
      if (there) refuse("a directory appeared before the file was created");
      throw new OwnedFsFailedWithoutEffect(e);
    }
    made = true;
    dir = next;
  }
  const here = await c.lstat(dir).catch(() => undefined);
  if (!here || !isDirectory(here) || (await sftpPhysicalPath(c, dir)) !== dir)
    refuse("the directory changed before the file was created");
  let handle: Buffer;
  try {
    handle = await c.open(io, SSH_FXF_WRITE | SSH_FXF_CREAT | SSH_FXF_EXCL);
  } catch (e) {
    // An exclusive create the server refused made nothing; one whose reply was lost may have
    // made the file, so its effect is unknown.
    if (!(e instanceof SftpStatusError)) throw lost(e);
    if (
      await c.lstat(io).then(
        () => true,
        () => false,
      )
    )
      refuse("a file appeared before it was created");
    if (made) throw e;
    throw new OwnedFsFailedWithoutEffect(e);
  }
  await finishWrite(c, handle, data, false);
}

/** Write all of `data` from the start, trim the rest when asked, and close: a failed close fails the write. */
async function finishWrite(c: SftpClient, handle: Buffer, data: Buffer, trim: boolean): Promise<void> {
  try {
    await writeAll(c, handle, data);
    if (trim) await c.truncateHandle(handle, data.length);
  } catch (e) {
    c.close(handle).catch(() => {});
    throw e;
  }
  // Awaited: a server may only report a failed flush (a full disk) on close.
  await c.close(handle);
}
