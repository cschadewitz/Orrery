/**
 * What a failed connection may say in a public CI artifact (#2159). The app's and its daemon's own
 * lines can hold paths, commands, configuration or a credential, so none of their text leaves here:
 * a line becomes one of the fixed codes below, with at most a bounded exit code, signal or timeout,
 * or it is only counted. The same holds for process command lines, which become a role.
 */

const DAEMON_ERRORS = [
  "WORKFLOW_INVALID",
  "CONFIG_INVALID",
  "CONFIG_STALE",
  "STORE_FORMAT",
  "STORE_LOCK_TIMEOUT",
  "RUN_STATE",
  "NOT_SUPPORTED",
  "INTERNAL",
] as const;
const SIGNALS = [
  "SIGABRT",
  "SIGBUS",
  "SIGHUP",
  "SIGILL",
  "SIGINT",
  "SIGKILL",
  "SIGSEGV",
  "SIGTERM",
  "SIGTRAP",
] as const;
const PROCESS_TYPES = ["zygote", "gpu-process", "utility", "renderer"] as const;

/** `value` when it is one of `known`, as that constant; anything else is `other`. */
const known = <T extends string>(values: readonly T[], value: string | undefined): T | "other" =>
  values.find((entry) => entry === value) ?? "other";

export type StartEvent =
  | { code: "daemon-credentials-ready" | "daemon-listening" | "first-start-refused" | "daemon-not-spawned" }
  | { code: "daemon-error"; error: (typeof DAEMON_ERRORS)[number] | "other" }
  | { code: "daemon-exited"; exitCode: number }
  | { code: "daemon-killed"; signal: (typeof SIGNALS)[number] | "other" }
  | { code: "daemon-handshake-timeout"; timeoutMs: number };

/** The fixed event a line of output stands for, or undefined for every line not on this list. */
export function startEvent(line: string): StartEvent | undefined {
  if (/^\[daemon\] authentication: token; local token file: /.test(line)) return { code: "daemon-credentials-ready" };
  if (/^\[daemon\] orrery daemon \S+ listening on /.test(line)) return { code: "daemon-listening" };
  if (line === "The first-run start of the local daemon returned no daemon") return { code: "first-start-refused" };
  if (line === "the bundled daemon could not be started before it answered hello")
    return { code: "daemon-not-spawned" };
  const error = /^\[daemon\] error \[([^\]]*)\]: /.exec(line);
  if (error) return { code: "daemon-error", error: known(DAEMON_ERRORS, error[1]) };
  const exited =
    /^the bundled daemon exited with code (\d{1,3}) before it answered hello$/.exec(line) ??
    /^the bundled daemon exited on its own \(code (\d{1,3}), signal null\)$/.exec(line);
  if (exited) return { code: "daemon-exited", exitCode: Number(exited[1]) };
  const killed =
    /^the bundled daemon was killed by (\S+) before it answered hello$/.exec(line) ??
    /^the bundled daemon exited on its own \(code null, signal (\S+)\)$/.exec(line);
  if (killed) return { code: "daemon-killed", signal: known(SIGNALS, killed[1]) };
  const timeout = /^the bundled daemon did not answer hello on \S+ within (\d{1,6})ms$/.exec(line);
  if (timeout) return { code: "daemon-handshake-timeout", timeoutMs: Number(timeout[1]) };
  return undefined;
}

export type ProcessRole = "app" | "daemon" | (typeof PROCESS_TYPES)[number] | "other";

/** What an installed process is, from its command line, none of which is kept. */
export function processRole(commandLine: string): ProcessRole {
  if (/\/orrery-daemon\.mjs(\s|$)/.test(commandLine)) return "daemon";
  const type = /\s--type=(\S+)/.exec(commandLine);
  return type ? known(PROCESS_TYPES, type[1]) : "app";
}

/** The events of one launch, each with the milliseconds since it. */
export class StartEvidence {
  private readonly events: (StartEvent & { atMs: number })[] = [];
  private readonly otherLines = { count: 0, lastAtMs: null as number | null };
  private appExit: { atMs: number; exitCode: number | null; signal: string | null } | undefined;

  constructor(private readonly now: () => number) {}

  line(text: string): void {
    const event = startEvent(text);
    if (event && this.events.length < 200) this.events.push({ atMs: this.now(), ...event });
    else {
      this.otherLines.count++;
      this.otherLines.lastAtMs = this.now();
    }
  }

  exited(exitCode: number | null, signal: string | null): void {
    this.appExit = { atMs: this.now(), exitCode, signal: signal && known(SIGNALS, signal) };
  }

  report(processes: { pid: number; commandLine: string }[]) {
    return {
      attachedAtMs: this.now(),
      appExit: this.appExit ?? null,
      events: [...this.events],
      otherLines: { ...this.otherLines },
      processes: processes.map(({ pid, commandLine }) => ({ pid, role: processRole(commandLine) })),
    };
  }
}
