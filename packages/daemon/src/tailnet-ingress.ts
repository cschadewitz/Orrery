/**
 * The tailnet ingress socket (#1644): where the second, opt-in listener lives that only
 * `tailscale serve` is configured to reach (`tailscale serve --https=443 unix:<socket>`).
 * The same socket, under the name "proxy socket" (#1863), is what a TLS-terminating sidecar
 * reaches when the daemon runs in a container: a Tailscale or Caddy container that shares the
 * socket's directory as a volume and runs as root or as the daemon's own user.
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
/** How long the stale-socket probe waits for an answer before it counts as uncertain. */
const PROBE_DEADLINE_MS = 1_000;

export interface IngressSocketChecks {
  /** The platform; tests pass `linux` to exercise the checks off Linux. */
  platform?: NodeJS.Platform | undefined;
  /** The daemon's user id; defaults to `process.getuid()`. */
  uid?: number | undefined;
  /** The stale-socket probe's deadline; tests shorten it. */
  probeDeadlineMs?: number | undefined;
  /** What the listener is called in a refusal: "tailnet ingress" (the default) or "proxy socket". */
  label?: string | undefined;
}

/**
 * Check the socket's directory and clear a stale socket, or throw `DaemonSecurityError`.
 * Returns the absolute socket path to listen on.
 */
export async function prepareIngressSocket(socketPath: string, checks: IngressSocketChecks = {}): Promise<string> {
  const platform = checks.platform ?? process.platform;
  const label = checks.label ?? "tailnet ingress";
  if (platform !== "linux") throw new DaemonSecurityError(`the ${label} listener is available on Linux hosts only`);
  if (!isAbsolute(socketPath)) throw new DaemonSecurityError(`${label} socket '${socketPath}' is not an absolute path`);
  const path = resolve(socketPath);
  if (Buffer.byteLength(path) > MAX_SOCKET_PATH_BYTES)
    throw new DaemonSecurityError(`${label} socket '${path}' is longer than a Unix socket path may be`);
  const uid = checks.uid ?? process.getuid?.();
  if (uid === undefined) throw new DaemonSecurityError("cannot tell which user the daemon runs as");

  await checkPrivateDirectory(dirname(path), uid, label);
  await clearStaleSocket(path, uid, checks.probeDeadlineMs ?? PROBE_DEADLINE_MS, label);
  return path;
}

/**
 * The directory must already exist as a real directory owned by the daemon's user with no
 * group or other access, and no ancestor may let anyone else swap it: each must be owned by
 * that user or root and not group- or world-writable, except a root-owned sticky directory
 * such as `/tmp`, whose entries only their owners can rename.
 */
async function checkPrivateDirectory(dir: string, uid: number, label: string): Promise<void> {
  const own = await lstat(dir).catch(() => undefined);
  if (!own?.isDirectory()) throw new DaemonSecurityError(`${label} directory '${dir}' is not an existing directory`);
  if (own.uid !== uid) throw new DaemonSecurityError(`${label} directory '${dir}' is not owned by the daemon's user`);
  if ((own.mode & 0o077) !== 0)
    throw new DaemonSecurityError(`${label} directory '${dir}' must be private (mode 0700)`);
  for (let parent = dirname(dir), child = dir; parent !== child; child = parent, parent = dirname(parent)) {
    const st = await lstat(parent).catch(() => undefined);
    if (!st?.isDirectory())
      throw new DaemonSecurityError(`'${parent}' above the ${label} directory is not a real directory`);
    if (st.uid !== uid && st.uid !== 0)
      throw new DaemonSecurityError(`'${parent}' above the ${label} directory is owned by another user`);
    const sharedWritable = (st.mode & 0o022) !== 0;
    const rootSticky = st.uid === 0 && (st.mode & 0o1000) !== 0;
    if (sharedWritable && !rootSticky)
      throw new DaemonSecurityError(`'${parent}' above the ${label} directory is writable by other users`);
  }
}

/**
 * Remove what a previous daemon left at the socket path, and only that: a socket owned by the
 * daemon's user that refused a connection within the deadline, and is still the same file
 * (device and inode) when it is removed. A live socket, a probe that did not answer in time or
 * failed another way, a symlink, a file, a directory, another user's socket, or an entry that
 * changed while it was probed refuses the ingress instead. The directory is private to the
 * daemon's user, so only that user or root could swap the entry between the last check and
 * the unlink.
 */
async function clearStaleSocket(path: string, uid: number, deadlineMs: number, label: string): Promise<void> {
  const st = await lstat(path).catch((e: NodeJS.ErrnoException) => {
    if (e.code === "ENOENT") return undefined;
    throw new DaemonSecurityError(`cannot inspect ${label} socket '${path}': ${e.code ?? e.message}`);
  });
  if (!st) return;
  if (!st.isSocket()) throw new DaemonSecurityError(`'${path}' exists and is not a socket; refusing to replace it`);
  if (st.uid !== uid) throw new DaemonSecurityError(`socket '${path}' belongs to another user; refusing to replace it`);
  const live = await new Promise<boolean | "unknown">((done) => {
    const probe = createConnection(path);
    const settle = (answer: boolean | "unknown") => {
      clearTimeout(timer);
      probe.destroy();
      done(answer);
    };
    const timer = setTimeout(() => settle("unknown"), deadlineMs);
    probe.once("connect", () => settle(true));
    probe.once("error", (e: NodeJS.ErrnoException) => settle(e.code === "ECONNREFUSED" ? false : "unknown"));
  });
  if (live === true) throw new DaemonSecurityError(`socket '${path}' is in use by another process`);
  if (live === "unknown") throw new DaemonSecurityError(`cannot tell whether socket '${path}' is still in use`);
  const again = await lstat(path).catch(() => undefined);
  if (!again?.isSocket() || again.uid !== uid || again.dev !== st.dev || again.ino !== st.ino)
    throw new DaemonSecurityError(`socket '${path}' changed while it was checked; refusing to replace it`);
  await unlink(path);
}
