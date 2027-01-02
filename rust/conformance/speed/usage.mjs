/**
 * The memory and processor time of a daemon, as each system tells them. `memory` and `peak` are megabytes of memory
 * in use (the resident or working set), `processor` is milliseconds, and `at` is when it was looked at.
 */
import { execFile, execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

/** Ticks of processor time are hundredths of a second everywhere Linux runs. */
const TICKS = 100;
function linux(pid) {
  const status = readFileSync(`/proc/${pid}/status`, "utf8");
  const kilobytes = (name) => Number(new RegExp(`^${name}:\\s+(\\d+) kB`, "m").exec(status)[1]);
  // The second field is the program's name, which may hold spaces.
  const fields = readFileSync(`/proc/${pid}/stat`, "utf8").split(") ").at(-1).split(" ");
  return {
    memory: kilobytes("VmRSS") / 1024,
    peak: kilobytes("VmHWM") / 1024,
    processor: ((Number(fields[11]) + Number(fields[12])) * 1000) / TICKS,
  };
}

/** What `ps -o rss=,time=` prints on macOS: kilobytes, and [hours:]minutes:seconds with hundredths. */
export function fromPs(text) {
  const [kilobytes, time] = text.trim().split(/\s+/);
  const seconds = time.split(":").reduce((sum, part) => sum * 60 + Number(part), 0);
  return { memory: Number(kilobytes) / 1024, processor: seconds * 1000 };
}
const PS = (pid) => ["-o", "rss=,time=", "-p", String(pid)];

/**
 * The daemon's part of all `processes`, as Windows lists them. `launcher` (launcher.mjs) started the command line, which
 * is the TypeScript daemon or waits for the Rust one that it started. That wait is part of what the Rust one costs.
 * The agents that a daemon started are not.
 */
export function fromWindows(processes, launcher) {
  const all = [processes].flat();
  const cli = all.find((one) => one.ParentProcessId === launcher && /^node/i.test(one.Name));
  if (!cli) return undefined;
  const rust = all.filter((one) => one.ParentProcessId === cli.ProcessId && /^orrery-daemon/i.test(one.Name));
  const sum = (of) => [cli, ...rust].reduce((total, one) => total + of(one), 0);
  return {
    memory: sum((one) => one.WorkingSetSize) / 1_048_576,
    // Windows says this one in kilobytes. The two programs may have had theirs at other moments, so the sum is a limit
    // that they did not pass together, and not what they took at once.
    peak: sum((one) => one.PeakWorkingSetSize) / 1024,
    // In tenths of a microsecond.
    processor: sum((one) => one.KernelModeTime + one.UserModeTime) / 10_000,
  };
}
const LIST =
  "Get-CimInstance Win32_Process -Filter \"Name like 'node%' or Name like 'orrery-daemon%'\" | Select-Object " +
  "Name,ProcessId,ParentProcessId,WorkingSetSize,PeakWorkingSetSize,KernelModeTime,UserModeTime | ConvertTo-Json -Compress";

/** Gives what looks at the daemon that was started as process `pid`, and what ends the looking. */
export function usageOf(pid) {
  if (process.platform === "linux") return { usage: () => ({ ...linux(pid), at: performance.now() }), end() {} };
  if (process.platform === "win32")
    return {
      usage() {
        const shell = ["-NoProfile", "-NonInteractive", "-Command", LIST];
        const used = fromWindows(JSON.parse(execFileSync("powershell.exe", shell, { encoding: "utf8" })), pid);
        return used && { ...used, at: performance.now() };
      },
      end() {},
    };
  // macOS does not say what the most was, so this looks each second. A shorter peak is missed.
  let peak = 0;
  const seen = (text) => {
    const used = fromPs(text);
    peak = Math.max(peak, used.memory);
    return { ...used, peak, at: performance.now() };
  };
  const timer = setInterval(() => execFile("ps", PS(pid), (error, text) => !error && text.trim() && seen(text)), 1_000);
  return {
    usage: () => seen(execFileSync("ps", PS(pid), { encoding: "utf8" })),
    end: () => clearInterval(timer),
  };
}
