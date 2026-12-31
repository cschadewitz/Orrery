/** Kernel-fence port selection for disposable fixtures (#807, #819, #1084, #1088).
 *
 * The update window fences a directory by listening on eight loopback ports hashed from its
 * identity (path, device, inode), and the first-run fence holds one such port for a workspace.
 * Those ports land anywhere in 20000-59999, and most of that
 * span overlaps the kernel's ephemeral (autobind) range, where every outgoing loopback
 * connection made by any process on the machine, including parallel test workers, takes
 * its local port. A fixture whose slot fell there failed with EADDRINUSE, or startup closed
 * as "unknown", whenever another worker happened to hold that port.
 *
 * Production keeps its mapping. Fixtures instead choose directory identities whose slots
 * lie outside the autobind range, so nothing the kernel assigns can collide with them. Only
 * the fixture's inode is chosen; every scenario still binds the real hashed ports. */
import { readFileSync } from "node:fs";
import { mkdir, rename, rm, stat } from "node:fs/promises";
import { createServer } from "node:net";
import { fenceBoot, fenceDirectory, fenceHash, fencePort } from "@orrery/protocol/first-run-fence";

export type FenceIdentity = ReturnType<typeof fenceDirectory>;

let domain: string | undefined;
/** Fixed for the life of a process, and reading it starts two programs on macOS. */
const kernelDomain = () => (domain ??= fenceBoot().kernelDomain);

/** Mirrors update-window's identity-to-port mapping: eight consecutive slots. */
export function fencePorts(identity: FenceIdentity): number[] {
  const start =
    20000 +
    (Number.parseInt(
      fenceHash(JSON.stringify(["orca-update-window-v1", kernelDomain(), identity])).slice(0, 8), // rename-keep: mirrors protocol's update-window guard, which keeps its pre-rename name
      16,
    ) %
      5000) *
      8;
  return Array.from({ length: 8 }, (_, slot) => start + slot);
}

let range: readonly [number, number] | undefined;
/** The kernel's ephemeral port range. Off Linux, or if it cannot be read, assume the widest
 * common range so selection stays conservative. */
export function autobindRange(): readonly [number, number] {
  if (range) return range;
  try {
    const [low, high] = readFileSync("/proc/sys/net/ipv4/ip_local_port_range", "utf8").trim().split(/\s+/).map(Number);
    if (Number.isInteger(low) && Number.isInteger(high) && low! > 0 && high! >= low!) return (range = [low!, high!]);
  } catch {
    // Fall through to the conservative default.
  }
  return (range = [32768, 65535]);
}

/** Which fences a fixture directory is held under: the update window's eight slots (the
 * default), the first-run fence's one port for a workspace, or both. */
export type Fences = { readonly updateWindow?: boolean; readonly firstRun?: boolean };
const UPDATE_WINDOW: Fences = { updateWindow: true };

/** Whether no port of `identity`, fenced under any of `paths` by `fences`, can be taken by kernel autobind. */
export function clearOfAutobind(
  identity: FenceIdentity,
  paths: readonly string[] = [identity.path],
  fences: Fences = UPDATE_WINDOW,
): boolean {
  const [low, high] = autobindRange();
  const clear = (port: number) => port < low || port > high;
  return paths.every((path) => {
    const at = { ...identity, path };
    return (!fences.updateWindow || fencePorts(at).every(clear)) && (!fences.firstRun || clear(fencePort(at)));
  });
}

/** Every port `identity`, fenced under any of `paths` by `fences`, binds. */
function portsOf(identity: FenceIdentity, paths: readonly string[], fences: Fences): number[] {
  return paths.flatMap((path) => {
    const at = { ...identity, path };
    return [...(fences.updateWindow ? fencePorts(at) : []), ...(fences.firstRun ? [fencePort(at)] : [])];
  });
}

/** Whether `identity`'s first-run port is also one of its own update-window slots. */
export function fencesOverlap(identity: FenceIdentity): boolean {
  return fencePorts(identity).includes(fencePort(identity));
}

/** Ports an earlier selection in this process chose, bound by now or about to be. */
const chosen = new Set<number>();

/** Whether `port` can be bound on loopback right now: nothing, in any process, listens on it. */
function bindable(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const probe = createServer();
    probe.once("error", () => resolve(false));
    probe.listen({ host: "127.0.0.1", port, exclusive: true }, () => probe.close(() => resolve(true)));
  });
}

/**
 * Whether every port of `identity` is clear of autobind, and also not held now. Clear of
 * autobind is not enough on its own: kernel fences are held for the life of the process that
 * took them, and every selected fixture lands in the same few thousand ports below the
 * autobind range, so a fixture in another worker can already be listening on one. The probe
 * rejects those; `chosen` rejects one picked here earlier and not yet bound. Only a fixture
 * in another worker selecting the same port in the moment between this probe and the bind
 * can still collide. True when the ports are now claimed for the caller.
 */
export async function claimFencePorts(
  identity: FenceIdentity,
  paths: readonly string[] = [identity.path],
  fences: Fences = UPDATE_WINDOW,
  /** The probe; a test passes its own to hold both of two overlapping claims past it. */
  free: (port: number) => Promise<boolean> = bindable,
): Promise<boolean> {
  if (!clearOfAutobind(identity, paths, fences)) return false;
  // One directory's two fences are held by different processes at once, so its first-run port
  // must not be one of its own update-window slots.
  if (fences.updateWindow && fences.firstRun && paths.some((path) => fencesOverlap({ ...identity, path })))
    return false;
  const ports = [...new Set(portsOf(identity, paths, fences))];
  if (ports.some((port) => chosen.has(port))) return false;
  for (const port of ports) if (!(await free(port))) return false;
  // Checked again and claimed in one synchronous step: a selection that overlapped the probes
  // above may have claimed one of these ports meanwhile.
  if (ports.some((port) => chosen.has(port))) return false;
  for (const port of ports) chosen.add(port);
  return true;
}

/** The ports of `identity`, fenced under any of `paths` by `fences`, that something listens on now. */
export async function heldPorts(
  identity: FenceIdentity,
  paths: readonly string[] = [identity.path],
  fences: Fences = UPDATE_WINDOW,
): Promise<number[]> {
  const held: number[] = [];
  for (const port of new Set(portsOf(identity, paths, fences))) if (!(await bindable(port))) held.push(port);
  return held;
}

/**
 * Rename the directory at `path` so its first-run port is one of its own update-window slots, clear
 * of autobind and free now, and return its new path: slot 0, which an update leaves to the daemon it
 * starts, or a later one, which it holds. Real directories overlap about once in 5,000 (#2698).
 * Only the name is searched, so nothing else is created. Slot 0 takes about 160,000 names, so the
 * limit is far above that.
 */
export async function selectOverlappingDirectory(path: string, slot: "first" | "later"): Promise<string> {
  const real = fenceDirectory(path);
  for (let n = 0; n < 5_000_000; n++) {
    const identity = { ...real, path: `${path}-${n}` };
    // The cheaper hash first: only about a third of ports are clear of autobind.
    if (!clearOfAutobind(identity, [identity.path], { firstRun: true })) continue;
    const at = fencePorts(identity).indexOf(fencePort(identity));
    if ((slot === "first" ? at !== 0 : at < 1) || !(await claimFencePorts(identity))) continue;
    await rename(path, identity.path);
    return identity.path;
  }
  throw new Error("No overlapping fixture identity clear of the autobind range");
}

const SELECTION_LIMIT = 256;

/** Replace the empty directory at `path` with fresh ones until its identity is clear of
 * autobind, and its ports free now, for `fences` under `path` and every alias (paths the same inode is later fenced
 * under, such as after a rename). Rejected directories are kept until the end so a freed
 * inode cannot come straight back. About a third of identities qualify per path and fence,
 * so this is bounded. */
export async function selectFenceDirectory(
  path: string,
  aliases: readonly string[] = [],
  fences: Fences = UPDATE_WINDOW,
): Promise<void> {
  const { mode } = await stat(path);
  const rejected: string[] = [];
  try {
    for (let attempt = 0; attempt < SELECTION_LIMIT; attempt++) {
      if (await claimFencePorts(fenceDirectory(path), [path, ...aliases], fences)) return;
      const aside = `${path}.rejected-${attempt}`;
      await rename(path, aside);
      rejected.push(aside);
      await mkdir(path, { mode: mode & 0o7777 });
    }
    throw new Error(`No fixture identity clear of the autobind range after ${SELECTION_LIMIT} directories`);
  } finally {
    for (const aside of rejected) await rm(aside, { recursive: true, force: true });
  }
}

/** Copy `source` to `path` (which must not exist) as a new inode clear of autobind, with its
 * ports free now, under
 * `path` and every alias. Each rejected copy is kept until the end, as above. */
export async function copyToFenceDirectory(
  source: string,
  path: string,
  copy: (from: string, to: string) => Promise<void>,
  aliases: readonly string[] = [],
): Promise<void> {
  const rejected: string[] = [];
  try {
    for (let attempt = 0; attempt < SELECTION_LIMIT; attempt++) {
      const candidate = `${path}.candidate-${attempt}`;
      await copy(source, candidate);
      if (await claimFencePorts(fenceDirectory(candidate), [path, ...aliases], UPDATE_WINDOW)) {
        await rename(candidate, path);
        return;
      }
      rejected.push(candidate);
    }
    throw new Error(`No fixture copy clear of the autobind range after ${SELECTION_LIMIT} directories`);
  } finally {
    for (const candidate of rejected) await rm(candidate, { recursive: true, force: true });
  }
}
