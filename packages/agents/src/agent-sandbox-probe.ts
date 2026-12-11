/**
 * The agent namespace preflight (#1862): can this process make the user, pid and mount
 * namespaces that agents' own sandboxes start from? Codex's closed executor runs through the
 * system's bubblewrap in its own user, pid and mount namespaces (codex-exec-isolation.ts), and
 * the Claude route's native sandbox uses bubblewrap on Linux too. A default Docker container
 * usually forbids creating a user namespace (its seccomp profile and capability set), Docker's
 * AppArmor profile denies the mounts inside one, and some hosts restrict them (Ubuntu 24.04's
 * `kernel.apparmor_restrict_unprivileged_userns`), so the daemon asks once at start and says
 * which it is.
 *
 * What it runs, and so all a pass shows:
 * - the root-owned system bubblewrap: a new user, pid and mount namespace with `/` bound
 *   read-only, a fresh `/proc` and a minimal `/dev`, running `/bin/true`;
 * - else the system `unshare`: a new user, pid and mount namespace (private propagation),
 *   running `/bin/true`, with no read-only view of anything.
 * `tools/codex-exec-host-probe.mjs` asks a similar first question with its own arguments (it
 * runs `cat /proc/self/attr/current`). Neither is either agent's complete sandbox profile (its
 * binds, network rules and seccomp filter). Nothing is written and no agent is started.
 *
 * Both answers are advisory, for the log only: each route still checks its own sandbox when it
 * starts a session and refuses when it cannot make one. Host settings are read only to explain a
 * failure, never to skip the attempt.
 */
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { systemBubblewrap, systemUnshare } from "./codex-exec-isolation.js";

export type AgentSandboxStatus =
  { available: true; via: "bubblewrap" | "unshare" } | { available: false; reason: string };

/** How a program ran: its exit code (or a signal as `null`) and the start of its error output. */
export interface ProbeRun {
  code: number | null;
  stderr: string;
}

export interface AgentSandboxProbeOptions {
  platform?: NodeJS.Platform | undefined;
  /** The system bubblewrap and unshare; default `systemBubblewrap()` and `systemUnshare()`. */
  bubblewrap?: string | undefined | null;
  unshare?: string | undefined | null;
  /** Reads a `/proc` value (a sysctl, or this process's AppArmor label); undefined when it cannot be read. */
  readSysctl?: ((path: string) => string | undefined) | undefined;
  /** Runs a program; the default spawns it with no input and a deadline. */
  run?: ((program: string, args: readonly string[]) => Promise<ProbeRun>) | undefined;
  /** The deadline of one run. Default 5 s. */
  timeoutMs?: number | undefined;
}

/** In Docker, what a refusal asks of the container: requirements, not a particular file. */
const SECCOMP_HINT =
  "creating a user namespace was refused; in Docker, the container's seccomp profile must allow it (Docker's default profile does not)";
const APPARMOR_HINT =
  "on a Docker host with AppArmor, the container needs an AppArmor profile that allows these mounts";
const PROC_HINT =
  "a fresh /proc could not be mounted in the new namespace; in Docker, the container's masked /proc paths prevent it";

function readProc(path: string): string | undefined {
  try {
    return readFileSync(path, "utf8").trim();
  } catch {
    return undefined;
  }
}

function spawnRun(timeoutMs: number) {
  return (program: string, args: readonly string[]): Promise<ProbeRun> =>
    new Promise((resolve) => {
      let stderr = "";
      let settled = false;
      const done = (run: ProbeRun) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(run);
      };
      const child = spawn(program, [...args], { stdio: ["ignore", "ignore", "pipe"], env: { PATH: "/usr/bin:/bin" } });
      const timer = setTimeout(() => {
        child.kill("SIGKILL");
        done({ code: null, stderr: "timed out" });
      }, timeoutMs);
      child.stderr?.on("data", (chunk: Buffer) => {
        if (stderr.length < 400) stderr += chunk.toString("utf8");
      });
      child.on("error", (e: NodeJS.ErrnoException) => done({ code: null, stderr: e.code ?? e.message }));
      child.on("close", (code) => done({ code, stderr: stderr.trim().slice(0, 300) }));
    });
}

/** A host setting that forbids unprivileged user namespaces, when one does: it explains a refusal. */
function hostSettingReason(read: (path: string) => string | undefined): string | undefined {
  if (read("/proc/sys/user/max_user_namespaces") === "0") return "user.max_user_namespaces is 0 on this host";
  if (read("/proc/sys/kernel/unprivileged_userns_clone") === "0")
    return "kernel.unprivileged_userns_clone is 0 on this host";
  return undefined;
}

/** Bubblewrap's and unshare's own words for "the kernel refused to make the namespace". */
const NAMESPACE_REFUSED =
  /no permissions to create (a )?new namespace|creating new namespace failed|setting up uid map|unshare failed|cannot open \/proc\/self\/uid_map/i;
/** ENOSPC from clone/unshare: the user namespace count limit, not a policy refusal. */
const NAMESPACE_LIMIT = /no space left on device/i;
/** Bubblewrap could not mount the fresh `/proc` (Docker's masked `/proc` paths make it not fully visible). */
const PROC_MOUNT = /can't mount proc|mount proc on/i;

/** Probe once; never throws. */
export async function probeAgentSandbox(options: AgentSandboxProbeOptions = {}): Promise<AgentSandboxStatus> {
  const platform = options.platform ?? process.platform;
  if (platform !== "linux") return { available: false, reason: "namespaces are checked on Linux only" };
  const read = options.readSysctl ?? readProc;
  const run = options.run ?? spawnRun(options.timeoutMs ?? 5_000);
  const bubblewrap = options.bubblewrap === undefined ? systemBubblewrap() : (options.bubblewrap ?? undefined);
  const unshare = options.unshare === undefined ? systemUnshare() : (options.unshare ?? undefined);
  if (!bubblewrap && !unshare)
    return { available: false, reason: "no root-owned bwrap or unshare in /usr/bin or /bin" };

  // Always attempted: a host setting such as kernel.unprivileged_userns_clone=0 binds only
  // unprivileged callers, so it can only explain a failure, not predict one.
  const attempt = bubblewrap
    ? await run(bubblewrap, [
        "--unshare-user",
        "--unshare-pid",
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "/bin/true",
      ])
    : await run(unshare!, [
        "--user",
        "--map-current-user",
        "--pid",
        "--fork",
        "--mount",
        "--propagation",
        "private",
        "--",
        "/bin/true",
      ]);
  if (attempt.code === 0) return { available: true, via: bubblewrap ? "bubblewrap" : "unshare" };
  const program = bubblewrap ?? unshare;
  const said = attempt.stderr.replace(/\s+/g, " ");
  const detail = said ? ` (${said})` : "";
  // This process's AppArmor confinement: Docker's `docker-default (enforce)`, or `unconfined`.
  const label = (read("/proc/self/attr/apparmor/current") ?? read("/proc/self/attr/current"))
    ?.replace(/\0/g, "")
    .trim();
  const confined = label !== undefined && label !== "" && !label.startsWith("unconfined");
  const denied = /permission denied/i.test(said);
  const host = hostSettingReason(read);

  if (NAMESPACE_LIMIT.test(said))
    return {
      available: false,
      reason: `the user namespace limit was reached (user.max_user_namespaces or this user's count)${detail}`,
    };
  if (NAMESPACE_REFUSED.test(said)) {
    if (host) return { available: false, reason: `${host}${detail}` };
    if (read("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") === "1" && !confined && denied)
      return {
        available: false,
        reason: `kernel.apparmor_restrict_unprivileged_userns is 1 on this host and no AppArmor profile allows ${program} user namespaces${detail}`,
      };
    return { available: false, reason: `${SECCOMP_HINT}${detail}` };
  }
  // A namespace was made, then a mount in it was refused: an AppArmor profile such as Docker's
  // docker-default, which denies mount.
  if (confined && denied && /mount|slave|pivot_root|remount/i.test(said))
    return {
      available: false,
      reason: `AppArmor profile ${label} denies the mounts agents' sandboxes need; ${APPARMOR_HINT}${detail}`,
    };
  // EPERM mounting the fresh /proc: Docker's masked and read-only /proc paths, even where
  // user namespaces themselves are allowed.
  if (PROC_MOUNT.test(said)) return { available: false, reason: `${PROC_HINT}${detail}` };
  if (read("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") === "1" && !confined && denied)
    return {
      available: false,
      reason: `kernel.apparmor_restrict_unprivileged_userns is 1 on this host and no AppArmor profile allows ${program} user namespaces${detail}`,
    };
  if (host) return { available: false, reason: `${host}${detail}` };
  return { available: false, reason: said ? `${program}: ${said}` : `${program} failed` };
}

/** The log line's subject: a preflight of namespaces, not a claim about either agent's sandbox. */
export const NAMESPACE_PREFLIGHT = "agent namespace preflight";

/**
 * The log line, advisory either way: `agent namespace preflight: passed via bubblewrap (advisory; ...)`
 * or `agent namespace preflight: failed (<reason>) (advisory; ...)`.
 */
export function namespacePreflightLine(status: AgentSandboxStatus): string {
  return status.available
    ? `${NAMESPACE_PREFLIGHT}: passed via ${status.via} (advisory: a user, pid and mount namespace can be made here; each agent route still checks its own sandbox when a session starts)`
    : `${NAMESPACE_PREFLIGHT}: failed (${status.reason}) (advisory: agent routes that need a sandbox still refuse when they cannot make one)`;
}
