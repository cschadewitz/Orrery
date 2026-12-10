/**
 * The agent sandbox self-check (#1862): can this process make the user namespace that agents'
 * own sandboxes need? Codex's closed executor runs through the system's bubblewrap in its own
 * user, pid and mount namespaces (codex-exec-isolation.ts), and the Claude route's native
 * sandbox uses bubblewrap on Linux too. A default Docker container usually forbids creating a
 * user namespace (its seccomp profile and capability set), Docker's AppArmor profile denies the
 * mounts inside one, and some hosts restrict them (Ubuntu 24.04's
 * `kernel.apparmor_restrict_unprivileged_userns`), so the daemon asks once at start and says
 * which it is, rather than letting a route claim a sandbox it does not have.
 *
 * The same question `tools/codex-exec-host-probe.mjs` asks first ("each system program alone"):
 * the root-owned system bubblewrap, else the system `unshare`, run with a new user and pid
 * namespace over a read-only view of `/`, running `/bin/true`. Nothing is written and no agent
 * is started. The answer is advice for the log only: each route still checks for itself when it
 * starts a session and refuses when its sandbox cannot be made.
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

const SECCOMP_HINT =
  "creating a user namespace was refused; in Docker, run the container with the seccomp profile docker/server/seccomp/orrery.json";
const APPARMOR_HINT =
  "on a Docker host with AppArmor, load docker/server/apparmor/orrery-server and run the container with compose.apparmor.yaml";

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

/** Why a host setting forbids unprivileged user namespaces, when one does. */
function hostSettingReason(read: (path: string) => string | undefined): string | undefined {
  if (read("/proc/sys/user/max_user_namespaces") === "0") return "user.max_user_namespaces is 0 on this host";
  if (read("/proc/sys/kernel/unprivileged_userns_clone") === "0")
    return "kernel.unprivileged_userns_clone is 0 on this host";
  return undefined;
}

/** Probe once; never throws. */
export async function probeAgentSandbox(options: AgentSandboxProbeOptions = {}): Promise<AgentSandboxStatus> {
  const platform = options.platform ?? process.platform;
  if (platform !== "linux") return { available: false, reason: "agent sandboxes are checked on Linux only" };
  const read = options.readSysctl ?? readProc;
  const run = options.run ?? spawnRun(options.timeoutMs ?? 5_000);
  const bubblewrap = options.bubblewrap === undefined ? systemBubblewrap() : (options.bubblewrap ?? undefined);
  const unshare = options.unshare === undefined ? systemUnshare() : (options.unshare ?? undefined);
  if (!bubblewrap && !unshare)
    return { available: false, reason: "no root-owned bwrap or unshare in /usr/bin or /bin" };
  const host = hostSettingReason(read);
  if (host) return { available: false, reason: host };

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
    : await run(unshare!, ["--user", "--map-current-user", "--pid", "--fork", "--", "/bin/true"]);
  if (attempt.code === 0) return { available: true, via: bubblewrap ? "bubblewrap" : "unshare" };
  const program = bubblewrap ?? unshare;
  const said = attempt.stderr.replace(/\s+/g, " ");
  const detail = said ? ` (${said})` : "";
  // This process's AppArmor confinement: Docker's `docker-default (enforce)`, or `unconfined`.
  const label = (read("/proc/self/attr/apparmor/current") ?? read("/proc/self/attr/current"))
    ?.replace(/\0/g, "")
    .trim();
  const confined = label !== undefined && label !== "" && !label.startsWith("unconfined");
  const refused = /permission denied/i.test(said);
  // A namespace was made, then a mount in it was refused: an AppArmor profile such as Docker's
  // docker-default, which denies mount.
  if (confined && refused && /mount|slave|pivot_root|remount/i.test(said))
    return {
      available: false,
      reason: `AppArmor profile ${label} denies the mounts agents' sandboxes need; ${APPARMOR_HINT}${detail}`,
    };
  if (read("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") === "1" && !confined && refused)
    return {
      available: false,
      reason: `kernel.apparmor_restrict_unprivileged_userns is 1 on this host and no AppArmor profile allows ${program} user namespaces${detail}`,
    };
  if (/operation not permitted|no permissions to create|permission denied|creating new namespace failed/i.test(said))
    return { available: false, reason: `${SECCOMP_HINT}${detail}` };
  return { available: false, reason: said ? `${program}: ${said}` : `${program} failed` };
}

/** The log line: `agent sandboxes: available` or `agent sandboxes: unavailable (<reason>)`. */
export function agentSandboxLine(status: AgentSandboxStatus): string {
  return status.available
    ? `agent sandboxes: available (${status.via})`
    : `agent sandboxes: unavailable (${status.reason})`;
}
