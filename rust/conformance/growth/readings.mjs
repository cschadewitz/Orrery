/** What Linux says of a daemon, and whether a list of such readings grows. */
import { execFileSync } from "node:child_process";
import { lstatSync, readdirSync, readFileSync, readlinkSync } from "node:fs";
import { join } from "node:path";

const text = (path) => {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return ""; // It ended, or closed, between the listing and this.
  }
};
const field = (status, name) => Number(new RegExp(`^${name}:\\s+(\\d+)`, "m").exec(status)?.[1] ?? 0);

/** The processes that `pid` began, and those that they did. */
export function offspring(pid) {
  const all = execFileSync("ps", ["-eo", "pid=,ppid="], { encoding: "utf8" })
    .trim()
    .split("\n")
    .map((line) => line.trim().split(/\s+/).map(Number));
  const found = [pid];
  for (const parent of found) for (const [child, by] of all) if (by === parent) found.push(child);
  return found.slice(1);
}

/** What each open descriptor is: a TCP connection, another socket, or what its link names. */
function descriptors(pid) {
  const tcp = new Set();
  for (const table of ["tcp", "tcp6"])
    for (const line of text(`/proc/${pid}/net/${table}`).split("\n").slice(1)) tcp.add(line.trim().split(/\s+/)[9]);
  const dir = `/proc/${pid}/fd`;
  return readdirSync(dir).flatMap((fd) => {
    try {
      const link = readlinkSync(join(dir, fd));
      const inode = /^socket:\[(\d+)\]$/.exec(link)?.[1];
      return inode ? [tcp.has(inode) ? "tcp" : "socket"] : [link.replace(/:\[\d+\]$/, "")];
    } catch {
      return [];
    }
  });
}

/** How many files there are under `dir`, and how many bytes they hold. A lock may go while it is looked at. */
function stored(dir) {
  let [files, bytes] = [0, 0];
  const look = (path) => {
    try {
      const found = lstatSync(path);
      if (found.isDirectory()) for (const name of readdirSync(path)) look(join(path, name));
      else [files, bytes] = [files + 1, bytes + found.size];
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
  };
  look(dir);
  return { files, bytes };
}

/**
 * The threads of `pid`, but for those that wait for work in Tokio's pool: as many as once worked side by side
 * are kept for the next time, up to a limit.
 */
const threads = (pid) =>
  readdirSync(`/proc/${pid}/task`).filter((task) => {
    const at = `/proc/${pid}/task/${task}`;
    return text(`${at}/comm`).trim() !== "tokio-rt-worker" || !text(`${at}/wchan`).includes("futex");
  }).length;

const memory = (pid) => field(text(`/proc/${pid}/status`), "RssAnon") * 1024;

/** Ask `pid` and its children to collect their garbage: SIGUSR2 to each that listens for it, as TIDY has them do. */
export function collect(pid) {
  for (const one of [pid, ...offspring(pid)]) {
    const caught = /^SigCgt:\s+([0-9a-f]+)/m.exec(text(`/proc/${one}/status`))?.[1] ?? "0";
    if ((BigInt(`0x${caught}`) >> 11n) & 1n) process.kill(one, "SIGUSR2");
  }
}

/** Everything that should be as it was when a daemon has done its work. `helpers` is the memory of its children. */
export function reading(pid, store) {
  const open = descriptors(pid);
  const { files, bytes } = stored(store);
  const children = offspring(pid);
  return {
    memory: memory(pid),
    helpers: children.reduce((sum, child) => sum + memory(child), 0),
    threads: threads(pid),
    descriptors: open.length,
    connections: open.filter((kind) => kind === "tcp").length,
    children: children.length,
    files,
    bytes,
    open,
  };
}

/** What a daemon has used of the machine since it began. */
export function use(pid) {
  // After the name, which may hold anything but the last parenthesis: fields 14 and 15, in hundredths of a second.
  const [user, system] = text(`/proc/${pid}/stat`)
    .replace(/^.*\) /s, "")
    .split(" ")
    .slice(11, 13)
    .map(Number);
  const io = text(`/proc/${pid}/io`);
  let wakeups = 0;
  for (const task of readdirSync(`/proc/${pid}/task`))
    wakeups += field(text(`/proc/${pid}/task/${task}/status`), "voluntary_ctxt_switches");
  return { cpuMs: (user + system) * 10, wakeups, writes: field(io, "syscw"), written: field(io, "wchar") };
}

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = sorted.length >> 1;
  return sorted.length % 2 === 1 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};

/** How much `values` grow from one round to the next: the median over all pairs, which one odd value does not move. */
export function slope(rounds, values) {
  const pairs = [];
  for (let i = 0; i < rounds.length; i++)
    for (let j = i + 1; j < rounds.length; j++) pairs.push((values[j] - values[i]) / (rounds[j] - rounds[i]));
  return median(pairs);
}

/** What a daemon's memory may gain without a meaning: its allocator keeps what it once had, in larger pieces. */
const NOISE = 1_048_576;

/**
 * Whether what a daemon holds grew to the end. Of what can be counted, everything must be back once the
 * daemon has rested, but for two that it may have opened late. Memory grows if the last third of the
 * readings is above the first by more than noise, and still rises: a cache that fills has a limit.
 */
export function grows(key, { readings, rest }) {
  const values = readings.map((one) => one[key]);
  if (key !== "memory" && key !== "helpers") return rest[key] > values[0] + 2;
  const third = Math.ceil(values.length / 3);
  const [first, last] = [values.slice(0, third), values.slice(-third)].map(median);
  const middle = median(values.slice(third, -third));
  return last - first > NOISE && last - middle > (last - first) / 4;
}
