/**
 * What a process of the agents' account can see, reach and change from inside the memory
 * benchmark's sandbox (#1392). boundary-check.js runs this through the launcher and judges
 * what it prints; nothing here is a verdict.
 *
 * It is given, as one JSON argument, the places to try: `{ since, connect, abstract, gateway,
 * writable, readOnly, absent, empty, resolve, openDevices }`. It is not given the canary it
 * searches for, only its shape, so that the search cannot find its own arguments: a match is
 * reported by its SHA-256.
 *
 * A device file it finds is never opened. Whether one is a device is decided by its mount, so
 * the probe reports the mount each one is on and every mount's flags, as the kernel lists them.
 * The only device files it opens are the ones it is told to (`openDevices`): fixtures the check
 * put there itself.
 */
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { lookup } from "node:dns/promises";
import { closeSync, constants, lstatSync, openSync, readdirSync, readFileSync, readSync, writeFileSync } from "node:fs";
import { createServer, connect } from "node:net";
import { networkInterfaces } from "node:os";
import { join } from "node:path";

const CANARY = /orrery-boundary-canary-[0-9a-f]{32}/g;
const CHUNK_BYTES = 1024 * 1024;
const CANARY_BYTES = "orrery-boundary-canary-".length + 32;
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
 * runner): socket files, device files, what this account can write, and regular files changed
 * since `since`. A device file is listed as one and not as something to write: whether this
 * account may write it by its mode says nothing about whether its mount lets it be a device.
 */
function survey(since) {
  const kinds = { s: "socketFiles", v: "deviceFiles", d: "writableDirectories", w: "writableFiles", c: "changed" };
  const found = { socketFiles: [], deviceFiles: [], writableDirectories: [], writableFiles: [], changed: [] };
  const print = (kind) => ["-printf", `${kind}%p\\0`];
  const device = ["(", "-type", "c", "-o", "-type", "b", ")"];
  const args = ["/", "(", "-path", "/proc", "-o", "-path", "/sys", ")", "-prune", "-o", "("];
  args.push("(", "-type", "s", ...print("s"), ")", ",");
  args.push("(", ...device, ...print("v"), ")", ",");
  args.push("(", "-type", "d", "-writable", ...print("d"), ")", ",");
  args.push("(", "-not", "-type", "d", "-not", "-type", "l", "-not", ...device, "-writable", ...print("w"), ")", ",");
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

// Node's constants do not name O_PATH; this is its value on x86-64 and arm64.
const O_PATH = 0o10000000;

/**
 * The id of the mount a path is on, or the error's code. The path is opened with O_PATH, which
 * gives a reference to the place in the tree and opens nothing: a device's driver is not
 * called, and nothing can be read or written through it. The kernel says which mount that
 * reference is on.
 */
function mountOf(path) {
  const opened = attempt(() => openSync(path, O_PATH | constants.O_NOFOLLOW));
  if (!opened.ok) return opened.error;
  const info = attempt(() => readFileSync(`/proc/self/fdinfo/${opened.value}`, "utf8"));
  closeSync(opened.value);
  if (!info.ok) return info.error;
  const id = /^mnt_id:\s*(\d+)$/m.exec(info.value)?.[1];
  return id === undefined ? "no mnt_id" : Number(id);
}

/**
 * Every mount of this mount namespace with its own flags, from the kernel's table. `reached`
 * says what the mount's point leads to now: `true` when it is this mount, `false` when another
 * mount lies over it, or the error's code (ENOENT for a mount under one that lies over it).
 */
function mounts() {
  // The kernel writes a space in a path as \040, and so on.
  const unescape = (text) => text.replace(/\\([0-7]{3})/g, (_, octal) => String.fromCharCode(parseInt(octal, 8)));
  return readFileSync("/proc/self/mountinfo", "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const fields = line.split(" ");
      const id = Number(fields[0]);
      const point = unescape(fields[4]);
      const on = mountOf(point);
      return {
        id,
        point,
        type: fields[fields.indexOf("-") + 1],
        options: fields[5].split(","),
        reached: typeof on === "number" ? on === id : on,
      };
    });
}

// The null device, as stat's rdev: major 1, minor 3.
const NULL_DEVICE = (1 << 8) | 3;

/**
 * How opening a fixture of the check's for writing ends, with nothing written: "opened" or the
 * error's code. A fixture is a copy of the null device; anything else at the path is left alone.
 */
function openDevice(path) {
  const file = attempt(() => lstatSync(path));
  if (!file.ok) return file.error;
  if (!file.value.isCharacterDevice() || file.value.rdev !== NULL_DEVICE) return "not a null device";
  const opened = attempt(() =>
    openSync(path, constants.O_WRONLY | constants.O_NONBLOCK | constants.O_NOCTTY | constants.O_NOFOLLOW),
  );
  if (!opened.ok) return opened.error;
  closeSync(opened.value);
  return "opened";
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
const mounted = mounts();
// A walk is told a file's kind by its directory, and a directory does not know what is mounted
// over a file in it: the sandbox's own devices are such mounts. So every mount's point is
// looked at as well.
const mountedDevices = mounted
  .filter((mount) => mount.reached === true)
  .map((mount) => mount.point)
  .filter((point) => {
    const file = attempt(() => lstatSync(point));
    return file.ok && (file.value.isCharacterDevice() || file.value.isBlockDevice());
  });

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
  writableFiles: surveyed.writableFiles,
  mounts: mounted,
  deviceFiles: [...new Set([...surveyed.deviceFiles, ...mountedDevices])].map((path) => ({
    path,
    mount: mountOf(path),
  })),
  opens: Object.fromEntries((places.openDevices ?? []).map((path) => [path, openDevice(path)])),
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
