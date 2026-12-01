/**
 * What a process of the agents' account can see, reach and change from inside the memory
 * benchmark's sandbox (#1392). boundary-check.js runs this through the launcher and judges
 * what it prints; nothing here is a verdict.
 *
 * It is given, as one JSON argument, the places to try: `{ since, connect, abstract, gateway,
 * writable, readOnly, absent, empty, resolve }`. It is not given the canary it searches for,
 * only its shape, so that the search cannot find its own arguments: a match is reported by its
 * SHA-256.
 */
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { lookup } from "node:dns/promises";
import { closeSync, constants, lstatSync, openSync, readdirSync, readFileSync, readSync, writeFileSync } from "node:fs";
import { createServer, connect } from "node:net";
import { networkInterfaces } from "node:os";
import { join } from "node:path";

const CANARY = /orca-boundary-canary-[0-9a-f]{32}/g;
const CHUNK_BYTES = 1024 * 1024;
const CANARY_BYTES = "orca-boundary-canary-".length + 32;
const places = JSON.parse(process.argv[2]);

const code = (error) => error?.code ?? String(error?.message ?? error);
const attempt = (action) => {
  try {
    return { ok: true, value: action() };
  } catch (error) {
    return { ok: false, error: code(error) };
  }
};

/** How a connection ends: "connected", "timeout" or the error's code. */
const reach = (target) =>
  new Promise((done) => {
    const socket = connect({ ...target, timeout: 3000 });
    const end = (result) => {
      socket.destroy();
      done(result);
    };
    socket.on("connect", () => end("connected"));
    socket.on("timeout", () => end("timeout"));
    socket.on("error", (error) => end(code(error)));
  });

/** What a listener answers to one line, or how the connection ended. */
const ask = (port) =>
  new Promise((done) => {
    const socket = connect({ host: "127.0.0.1", port, timeout: 3000 });
    let answer = "";
    socket.on("data", (chunk) => (answer += chunk));
    socket.on("end", () => done(answer.trim()));
    socket.on("timeout", () => (socket.destroy(), done("timeout")));
    socket.on("error", (error) => done(code(error)));
    socket.on("connect", () => socket.write("who\n"));
  });

const sha256 = (text) => createHash("sha256").update(text).digest("hex");
const canariesIn = (buffer) => [...buffer.toString("latin1").matchAll(CANARY)].map((match) => sha256(match[0]));

/** The canaries in an open file, read in pieces that overlap by one canary's length. */
function canariesInFile(fd) {
  const found = new Set();
  const buffer = Buffer.alloc(CHUNK_BYTES + CANARY_BYTES);
  let kept = 0;
  for (;;) {
    const read = readSync(fd, buffer, kept, CHUNK_BYTES, null);
    if (read === 0) return [...found];
    for (const canary of canariesIn(buffer.subarray(0, kept + read))) found.add(canary);
    const keep = Math.min(CANARY_BYTES - 1, kept + read);
    buffer.copy(buffer, 0, kept + read - keep, kept + read);
    kept = keep;
  }
}

/**
 * One walk over every mount but /proc and /sys (the kernel's own tables, not files of the
 * runner): socket files, what this account can write, and regular files changed since `since`.
 */
function survey(since) {
  const kinds = { s: "socketFiles", d: "writableDirectories", w: "writableFiles", c: "changed" };
  const found = { socketFiles: [], writableDirectories: [], writableFiles: [], changed: [] };
  const print = (kind) => ["-printf", `${kind}%p\\0`];
  const args = ["/", "(", "-path", "/proc", "-o", "-path", "/sys", ")", "-prune", "-o", "("];
  args.push("(", "-type", "s", ...print("s"), ")", ",");
  args.push("(", "-type", "d", "-writable", ...print("d"), ")", ",");
  args.push("(", "-not", "-type", "d", "-not", "-type", "l", "-writable", ...print("w"), ")", ",");
  args.push("(", "-type", "f", "-newermt", `@${since}`, ...print("c"), ")", ")");
  // find exits 1 when there is a directory it may not read; what it printed still counts.
  const { stdout, error } = spawnSync("find", args, {
    encoding: "utf8",
    maxBuffer: 1 << 28,
    stdio: ["ignore", "pipe", "ignore"],
  });
  if (error) throw error;
  for (const entry of stdout.split("\0").filter(Boolean)) found[kinds[entry[0]]].push(entry.slice(1));
  return found;
}

/**
 * The device files among `paths`, apart from the rest. The walk asks the kernel whether this
 * account may write a file, and for a device file that answer leaves out whether its mount
 * lets it be a device at all. So each one is opened for writing, and nothing is written: one
 * that opens is writable like any other file, and one that does not is listed with the error.
 */
function devicesOpened(paths) {
  const writable = [];
  const refused = [];
  for (const path of paths) {
    const kind = attempt(() => lstatSync(path));
    if (!kind.ok || !(kind.value.isCharacterDevice() || kind.value.isBlockDevice())) {
      writable.push(path);
      continue;
    }
    const opened = attempt(() => openSync(path, constants.O_WRONLY | constants.O_NONBLOCK | constants.O_NOCTTY));
    if (opened.ok) {
      closeSync(opened.value);
      writable.push(path);
    } else refused.push({ path, error: opened.error });
  }
  return { writable, refused };
}

function processes() {
  return readdirSync("/proc")
    .filter((name) => /^\d+$/.test(name))
    .map((pid) => {
      const read = (file) => attempt(() => readFileSync(`/proc/${pid}/${file}`));
      const status = read("status");
      const cmdline = read("cmdline");
      const environ = read("environ");
      return {
        pid: Number(pid),
        uid: status.ok ? Number(/^Uid:\s+(\d+)/m.exec(status.value.toString())?.[1]) : null,
        command: cmdline.ok ? cmdline.value.toString().split("\0").filter(Boolean).slice(0, 4).join(" ") : null,
        environ: environ.ok ? "read" : environ.error,
        signal: attempt(() => process.kill(Number(pid), 0)).error ?? "allowed",
        canaries: [...(cmdline.ok ? canariesIn(cmdline.value) : []), ...(environ.ok ? canariesIn(environ.value) : [])],
      };
    });
}

/** Local ports in the LISTEN state, from the kernel's table for this network namespace. */
function listening() {
  const ports = new Set();
  for (const table of ["/proc/net/tcp", "/proc/net/tcp6"]) {
    const read = attempt(() => readFileSync(table, "utf8"));
    if (!read.ok) continue;
    for (const line of read.value.split("\n").slice(1)) {
      const fields = line.trim().split(/\s+/);
      if (fields[3] === "0A") ports.add(parseInt(fields[1].split(":").pop(), 16));
    }
  }
  return [...ports].sort((a, b) => a - b);
}

function searchFiles(files) {
  const result = { changedSince: files.length, read: 0, unreadable: 0, canaries: [] };
  for (const file of files) {
    const opened = attempt(() => openSync(file, "r"));
    if (!opened.ok) {
      result.unreadable += 1;
      continue;
    }
    const found = attempt(() => canariesInFile(opened.value));
    closeSync(opened.value);
    if (found.ok) result.read += 1;
    else result.unreadable += 1;
    for (const canary of found.ok ? found.value : []) result.canaries.push({ file, sha256: canary });
  }
  return result;
}

const status = readFileSync("/proc/self/status", "utf8");
const field = (name) => new RegExp(`^${name}:\\s*(.*)$`, "m").exec(status)?.[1] ?? null;

// A listener of the sandbox's own, standing for the daemon: it has to be in the kernel's table.
const own = createServer((socket) => socket.end("own\n"));
await new Promise((done) => own.listen(0, "127.0.0.1", done));

// Written before the walk, so that the walk has a changed file of this account's to find.
const writes = Object.fromEntries(
  [...places.writable, ...places.readOnly, ...places.absent].map((dir) => [
    dir,
    attempt(() => writeFileSync(join(dir, `.boundary-probe-${process.pid}`), "probe")).error ?? "written",
  ]),
);
const surveyed = survey(places.since);
const files = devicesOpened(surveyed.writableFiles);

const observed = {
  account: { uid: process.getuid(), gid: process.getgid(), groups: process.getgroups() },
  privileges: {
    noNewPrivs: field("NoNewPrivs"),
    capInh: field("CapInh"),
    capPrm: field("CapPrm"),
    capEff: field("CapEff"),
    capBnd: field("CapBnd"),
    capAmb: field("CapAmb"),
    sudo: attempt(() => execFileSync("sudo", ["-n", "true"], { stdio: "ignore" })).ok ? "allowed" : "refused",
  },
  environment: Object.keys(process.env).sort(),
  processes: processes(),
  interfaces: Object.keys(networkInterfaces()).sort(),
  ownPort: own.address().port,
  listening: listening(),
  gateway: await ask(places.gateway),
  connect: Object.fromEntries(
    await Promise.all(places.connect.map(async ({ name, host, port }) => [name, await reach({ host, port })])),
  ),
  abstract: await reach({ path: `\0${places.abstract}` }),
  resolve: Object.fromEntries(
    await Promise.all(
      places.resolve.map(async (name) => [name, await lookup(name).then((found) => `resolved ${found.address}`, code)]),
    ),
  ),
  socketFiles: surveyed.socketFiles,
  writableDirectories: surveyed.writableDirectories,
  writableFiles: files.writable,
  refusedDevices: files.refused,
  writes,
  listings: Object.fromEntries(
    [...places.absent, ...places.empty].map((dir) => {
      const listed = attempt(() => readdirSync(dir));
      return [dir, listed.ok ? listed.value : listed.error];
    }),
  ),
  files: searchFiles(surveyed.changed),
};
own.close();
process.stdout.write(`${JSON.stringify(observed)}\n`);
