/**
 * The tailnet ingress socket (#1644): where the second, opt-in listener lives that only
 * `tailscale serve` is configured to reach (`tailscale serve --https=443 unix:<socket>`).
 *
 * Linux only - serve proxies to Unix sockets on Linux and macOS, and daemon hosts are Linux.
 * Everything here fails closed: a directory that is not the daemon user's private directory,
 * or anything at the socket path that is not a dead socket of ours, refuses the ingress rather
 * than being repaired or replaced. The transport rules for requests that arrive on the socket
 * are `TransportGate`'s ingress profile (auth/transport.ts); `docs/daemon-security.md` has both.
 *
 * Only root and the daemon's own user can connect to a 0600 socket. tailscaled is root. A
 * process running as the daemon's user can connect too, and can forge serve's headers; it can
 * already read the local owner token, so the credential stays the boundary.
 */
import { lstat, unlink } from "node:fs/promises";
import { createConnection } from "node:net";
import { dirname, isAbsolute, resolve } from "node:path";
import { DaemonSecurityError } from "./auth/transport.js";

/** `sun_path` holds 108 bytes on Linux, including the terminating NUL. */
const MAX_SOCKET_PATH_BYTES = 107;

export interface IngressSocketChecks {
  /** The platform; tests pass `linux` to exercise the checks off Linux. */
  platform?: NodeJS.Platform | undefined;
  /** The daemon's user id; defaults to `process.getuid()`. */
  uid?: number | undefined;
}

/**
 * Check the socket's directory and clear a stale socket, or throw `DaemonSecurityError`.
 * Returns the absolute socket path to listen on.
 */
export async function prepareIngressSocket(socketPath: string, checks: IngressSocketChecks = {}): Promise<string> {
  const platform = checks.platform ?? process.platform;
  if (platform !== "linux")
    throw new DaemonSecurityError("the tailnet ingress listener is available on Linux hosts only");
  if (!isAbsolute(socketPath))
    throw new DaemonSecurityError(`tailnet ingress socket '${socketPath}' is not an absolute path`);
  const path = resolve(socketPath);
  if (Buffer.byteLength(path) > MAX_SOCKET_PATH_BYTES)
    throw new DaemonSecurityError(`tailnet ingress socket '${path}' is longer than a Unix socket path may be`);
  const uid = checks.uid ?? process.getuid?.();
  if (uid === undefined) throw new DaemonSecurityError("cannot tell which user the daemon runs as");

  await checkPrivateDirectory(dirname(path), uid);
  await clearStaleSocket(path, uid);
  return path;
}

/**
 * The directory must already exist as a real directory owned by the daemon's user with no
 * group or other access, and no ancestor may let anyone else swap it: each must be owned by
 * that user or root and not group- or world-writable, except a root-owned sticky directory
 * such as `/tmp`, whose entries only their owners can rename.
 */
async function checkPrivateDirectory(dir: string, uid: number): Promise<void> {
  const own = await lstat(dir).catch(() => undefined);
  if (!own?.isDirectory())
    throw new DaemonSecurityError(`tailnet ingress directory '${dir}' is not an existing directory`);
  if (own.uid !== uid)
    throw new DaemonSecurityError(`tailnet ingress directory '${dir}' is not owned by the daemon's user`);
  if ((own.mode & 0o077) !== 0)
    throw new DaemonSecurityError(`tailnet ingress directory '${dir}' must be private (mode 0700)`);
  for (let parent = dirname(dir), child = dir; parent !== child; child = parent, parent = dirname(parent)) {
    const st = await lstat(parent).catch(() => undefined);
    if (!st?.isDirectory())
      throw new DaemonSecurityError(`'${parent}' above the tailnet ingress directory is not a real directory`);
    if (st.uid !== uid && st.uid !== 0)
      throw new DaemonSecurityError(`'${parent}' above the tailnet ingress directory is owned by another user`);
    const sharedWritable = (st.mode & 0o022) !== 0;
    const rootSticky = st.uid === 0 && (st.mode & 0o1000) !== 0;
    if (sharedWritable && !rootSticky)
      throw new DaemonSecurityError(`'${parent}' above the tailnet ingress directory is writable by other users`);
  }
}

/**
 * Remove what a previous daemon left at the socket path, and only that: a socket owned by the
 * daemon's user that no longer accepts connections. A live socket, a symlink, a file, a
 * directory or another user's socket refuses the ingress instead.
 */
async function clearStaleSocket(path: string, uid: number): Promise<void> {
  const st = await lstat(path).catch((e: NodeJS.ErrnoException) => {
    if (e.code === "ENOENT") return undefined;
    throw new DaemonSecurityError(`cannot inspect tailnet ingress socket '${path}': ${e.code ?? e.message}`);
  });
  if (!st) return;
  if (!st.isSocket()) throw new DaemonSecurityError(`'${path}' exists and is not a socket; refusing to replace it`);
  if (st.uid !== uid) throw new DaemonSecurityError(`socket '${path}' belongs to another user; refusing to replace it`);
  const live = await new Promise<boolean | "unknown">((done) => {
    const probe = createConnection(path);
    probe.once("connect", () => {
      probe.destroy();
      done(true);
    });
    probe.once("error", (e: NodeJS.ErrnoException) => done(e.code === "ECONNREFUSED" ? false : "unknown"));
  });
  if (live === true) throw new DaemonSecurityError(`socket '${path}' is in use by another process`);
  if (live === "unknown") throw new DaemonSecurityError(`cannot tell whether socket '${path}' is still in use`);
  await unlink(path);
}
