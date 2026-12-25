/** What goes wrong with the machine under a daemon in faults.mjs: its disk, its files, its limits, its clock. */
import { execFileSync } from "node:child_process";
import {
  closeSync,
  existsSync,
  fstatSync,
  ftruncateSync,
  mkdirSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  statfsSync,
  statSync,
  utimesSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { join } from "node:path";

const PAGE = 4096;
const run = (program, ...args) => execFileSync(program, args, { stdio: ["ignore", "pipe", "pipe"], encoding: "utf8" });

/** The small file system that holds a workspace and its store, mounted at `at`. */
export class Disk {
  constructor(at) {
    this.at = at;
  }

  /** Begin with an empty one. What an earlier one held goes with the last process that has it open. */
  renew() {
    mkdirSync(this.at, { recursive: true });
    this.remove();
    run("mount", "-t", "tmpfs", "-o", "size=64m,mode=755", "tmpfs", this.at);
  }

  /** A roomy one inside it, for what the agents write themselves: their programs are not under test. */
  aside(path) {
    mkdirSync(path, { recursive: true });
    const inside = readdirSync(path);
    if (inside.length > 0) throw new Error(`${path} holds ${inside}`);
    run("mount", "-t", "tmpfs", "-o", "size=16m,mode=777", "tmpfs", path);
  }

  remove() {
    for (const line of readFileSync("/proc/self/mountinfo", "utf8").split("\n").reverse()) {
      const path = line.split(" ")[4];
      if (path === this.at || path?.startsWith(`${this.at}/`)) run("umount", "--lazy", path);
    }
  }

  get filler() {
    return join(this.at, "filler");
  }

  /**
   * Take all that is left but for some pages of 4 KB. A file goes on growing to the end of the last page it has, so a line that is
   * added is written in part where that is shorter.
   */
  fill(pages = 0) {
    const file = openSync(this.filler, "a");
    for (let size = 1 << 20; size >= PAGE; size /= 2)
      try {
        for (const chunk = Buffer.alloc(size); writeSync(file, chunk) === size;);
      } catch (error) {
        if (error.code !== "ENOSPC") throw error;
      }
    ftruncateSync(file, fstatSync(file).size - pages * PAGE);
    closeSync(file);
    if (statfsSync(this.at).bavail !== pages) throw new Error("the disk is not as full as it should be");
  }

  free() {
    rmSync(this.filler, { force: true });
  }

  /** How many bytes a file can grow without a new page. */
  slack(path) {
    return (PAGE - (statSync(path).size % PAGE)) % PAGE;
  }

  /** The kernel refuses this while a file is open for writing, and then says so. */
  readOnly() {
    run("mount", "-o", "remount,ro", this.at);
  }

  writable() {
    run("mount", "-o", "remount,rw", this.at);
  }
}

/**
 * The limits of a process that runs: `limit(pid, "nofile", 64)`. Resolves with a function that lifts it again.
 * `through` is the account of the process, which may lower its own limits where root may not touch them.
 */
export function limit(pid, resource, value, through = []) {
  const [name, of] = [`--${resource}`, ["prlimit", "--pid", String(pid)]];
  const prlimit = (...args) => run(...through, ...of, ...args);
  const before = prlimit(name, "--noheadings", "--raw", "--output=SOFT").trim();
  prlimit(`${name}=${value}:`);
  return () => prlimit(`${name}=${before}:`);
}

export const descriptors = (pid) => readdirSync(`/proc/${pid}/fd`).length;

/** An account that is nobody's, for a daemon whose files the kernel really guards. */
export const NOBODY = 65_534;
export const asNobody = ["setpriv", `--reuid=${NOBODY}`, `--regid=${NOBODY}`, "--clear-groups", "--"];
export const giveToNobody = (path) => run("chown", "-R", `${NOBODY}:${NOBODY}`, path);

/** A clock that a file moves, for programs that are started with `env` (Debian and Ubuntu: `faketime`). */
export class Clock {
  static library = ["x86_64", "aarch64"]
    .map((machine) => `/usr/lib/${machine}-linux-gnu/faketime/libfaketime.so.1`)
    .find((path) => existsSync(path));

  constructor(dir) {
    this.file = join(dir, "clock");
    this.moves = 0;
    this.move("+0");
    this.env = {
      LD_PRELOAD: Clock.library,
      FAKETIME_TIMESTAMP_FILE: this.file,
      FAKETIME_NO_CACHE: "1",
      // What measures how long something took goes on as it did, as when a person sets the clock.
      FAKETIME_DONT_FAKE_MONOTONIC: "1",
      // Files keep the times they really have.
      NO_FAKE_STAT: "1",
    };
  }

  /** Set the clock to the real time and `offset`: "+1h", "-1h", "+0". */
  move(offset) {
    writeFileSync(this.file, `${offset}\n`);
    utimesSync(this.file, new Date(), new Date(Date.now() + ++this.moves));
  }
}
