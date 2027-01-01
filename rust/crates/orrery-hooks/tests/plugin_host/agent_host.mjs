// A program that answers as the plugin host does for one agent host, for agent_host.rs. Host "odd" answers nonsense.
import { exec, spawn } from "node:child_process";
import { access, mkdir, readFile, stat, writeFile } from "node:fs/promises";
import path from "node:path";

const frame = (kind, payload) => {
  const header = Buffer.alloc(5);
  header.writeUInt32BE(payload.length);
  header[4] = kind;
  process.stdout.write(Buffer.concat([header, payload]));
};
const say = (message) => frame(0, Buffer.from(JSON.stringify(message)));
const bytes = (stream, data) => {
  const name = Buffer.alloc(4);
  name.writeUInt32BE(stream);
  frame(1, Buffer.concat([name, data]));
};

const processes = new Map();
const stdins = new Map();
/** How much the daemon may be sent on each stream, and who waits for more. */
const outlets = new Map();
async function sendAll(stream, output) {
  const outlet = { room: 256 * 1024, more: () => {} };
  outlets.set(stream, outlet);
  for await (let data of output)
    while (data.length > 0) {
      if (outlet.room === 0) await new Promise((more) => (outlet.more = more));
      const part = data.subarray(0, outlet.room);
      outlet.room -= part.length;
      bytes(stream, part);
      data = data.subarray(part.length);
    }
}
const cancelled = [];
let count = 0;
const exists = (file) =>
  access(file).then(
    () => true,
    () => false,
  );

const refusal = ({ name, message, code }) => ({
  kind: "error",
  name,
  message,
  ...(code === "ENOENT" ? { missing: true } : {}),
});
const refuse = (error) => {
  throw refusal(error);
};

const FAILURES = {
  "not-dispatched": { kind: "error", name: "Error", message: "it changed", ownedFs: "not-dispatched" },
  "too-large": { kind: "error", name: "Error", message: "it is larger", ownedFs: "too-large" },
  "without-effect": { kind: "orrery", code: "AGENT_TRANSPORT", message: "no way in", ownedFs: "without-effect" },
  unknown: { kind: "error", name: "Error", message: "it stopped" },
};
/** Checked file access: fails as the file's name says, or says what it was asked. */
const checked = (params) => {
  const file = path.posix.basename(params.io ?? params.binding.io);
  if (Object.hasOwn(FAILURES, file)) throw FAILURES[file];
  return JSON.stringify(params);
};
const BINDING = { io: "/real/a", exists: true, anchor: "/real/a", identity: "1:2" };
const TARGETS = {
  outside: { ok: false, reason: "outside" },
  unresolvable: { ok: false, reason: "unresolvable" },
  other: { ok: false, reason: "by its color" },
  resolved: { ok: true, io: "/real/a", asWritten: "/work/a" },
  unbound: { ok: true, io: "/real/a", asWritten: "/work/a", bound: {} },
  bound: { ok: true, io: "/real/a", asWritten: "/work/a", bound: { binding: BINDING } },
  nonsense: { ok: true, io: "/real/a" },
};

/** Calls of the daemon that wait for its answer. */
const asked = new Map();
const ask = (method, params) =>
  new Promise((resolve, reject) => {
    asked.set(asked.size + 1, { resolve, reject });
    say({ op: "call", id: asked.size, method, params });
  });
const FILE = { outcome: "copied", size: 6, version: "1:2", path: "a.txt" };
const COPIES = {
  unchanged: { outcome: "unchanged", path: "a.txt" },
  refused: { outcome: "refused", reason: "not-a-file" },
  "refused-oddly": { outcome: "refused", reason: "by its color" },
  "too-large": { outcome: "tooLarge", size: 9 },
  changed: { outcome: "changed" },
  gone: { outcome: "gone" },
  withheld: { outcome: "withheld", reason: "tooLarge", detail: "not sent" },
  unsupported: { outcome: "unsupported", detail: "not here" },
  nonsense: { outcome: "copied", size: "s3cret" },
};
let overdue;
const NOW = {
  outcome: "looked",
  files: [null, { path: "a.txt", size: 1, changedAt: 1.5 }, { path: "b.txt", size: 2 }],
};
const LOOKS = {
  far: { outcome: "looked", files: [{ path: "a.txt", size: 1, changedAt: 1.8e22 }] },
  gone: { outcome: "gone" },
  unsupported: { outcome: "unsupported", detail: "not here" },
  nonsense: { outcome: "looked", files: "s3cret" },
};
const CHANGES = {
  gone: { outcome: "gone" },
  "no-git": { outcome: "no-git" },
  failed: { outcome: "failed", detail: "no answer" },
  oddly: { outcome: "listed", gaps: ["by its color"] },
};

const methods = {
  "host.fs.workspace.copy": async ({ copy, request }) => {
    if (Object.hasOwn(COPIES, request.path)) return COPIES[request.path];
    const give = (text) => ask("host.fs.workspace.piece", { copy, bytes: Buffer.from(text).toString("base64") });
    if (request.path === "overdue") overdue = give;
    // Not one after the other, as a plugin may do it too.
    else await Promise.all([give("abc"), give("def")]);
    return { ...FILE, path: JSON.stringify(request) };
  },
  "host.fs.workspace.look": ({ request }) => LOOKS[request.paths[0]] ?? NOW,
  "host.fs.workspace.changes": ({ request }) => ({
    names: ["b.txt", null, JSON.stringify(request)],
    changes: CHANGES[request.base] ?? { outcome: "listed", gaps: ["changed", "untracked", "nested", "time", "size"] },
  }),
  "test.overdue": () => overdue("late").catch((error) => error.message),
  "host.fs.bound.read": checked,
  "host.fs.bound.write": checked,
  "host.fs.bound.writeCompatibility": checked,
  "host.fs.remoteOwned.resolve": ({ path: file, roots }) =>
    roots.join() === "/work,/more" ? TARGETS[path.posix.basename(file)] : undefined,
  "host.fs.remoteOwned.read": checked,
  "host.fs.remoteOwned.write": checked,
  "host.fs.remoteOwned.stillBound": ({ path: file, binding }) => file === "/work/a" && binding.identity === "1:2",
  "host.fs.remoteOwned.readBound": checked,
  "host.fs.remoteOwned.writeBound": checked,
  "host.ssh.baseArgs": () => ["-T", "example.invalid"],
  "host.ssh.remoteCommand": ({ script }) => ["bash", "-lc", script],
  "host.fs.readFile": ({ path: file }) => readFile(file, "utf8").catch(refuse),
  "host.fs.readFileBytes": async ({ path: file, maxBytes }) => {
    if (file === "never") return new Promise(() => {});
    const { size } = await stat(file).catch(refuse);
    if (size > maxBytes) return { tooLarge: { maxBytes, size } };
    return { bytes: await readFile(file, "base64") };
  },
  "host.fs.writeFile": ({ path: file, content }) => writeFile(file, content),
  "host.fs.writeFileBytes": async ({ path: file, size, write }) => {
    const parts = [];
    for (;;) {
      const piece = await ask("host.fs.writeFileBytes.piece", { write });
      if (piece === null) break;
      parts.push(Buffer.from(piece, "base64"));
      if (path.posix.basename(file) === "lost") throw refusal({ name: "Error", message: "the disk is gone" });
    }
    const all = Buffer.concat(parts);
    if (all.length !== size) throw refusal({ name: "Error", message: `got ${all.length} of ${size}` });
    await writeFile(file, all);
    overdue = () => ask("host.fs.writeFileBytes.piece", { write });
  },
  "host.fs.exists": ({ path: file }) => exists(file),
  "host.fs.existsMany": ({ paths }) => Promise.all(paths.map(exists)),
  // What a method that promises nothing gives is ignored: `mkdir` gives the first directory it made.
  "host.fs.mkdirp": ({ path: file }) => mkdir(file, { recursive: true }),
  "host.exec": ({ command, options: { cwd, stdin, timeoutMs: timeout } }) =>
    new Promise((resolve) => {
      const child = exec(command, { cwd, timeout, killSignal: "SIGKILL" }, (error, stdout, stderr) =>
        resolve({ code: error ? error.code : 0, stdout, stderr }),
      );
      child.stdin.end(stdin ?? "");
    }),
  "host.execStatus": ({ command, timeoutMs: timeout }) =>
    new Promise((resolve) => exec(command, { timeout }, (error) => resolve(error ? error.code : 0))),
  "host.joinPath": ({ parts }) => {
    if (parts.includes("never")) throw { kind: "error", name: "Error", message: "no such drive" };
    return path.posix.join(...parts);
  },
  "host.spawnAgent": ({ agent, options }) => {
    const id = ++count;
    const stream = 100 + id;
    // It is gone before anyone can have read that it was started.
    if (agent.id === "brief") {
      queueMicrotask(() =>
        say({ op: "notify", method: "process.exited", params: { process: id, code: 7, signal: null } }),
      );
      bytes(stream, Buffer.alloc(0));
      return { process: id, stream, stdio: true };
    }
    const secrets = options.secrets?.map(({ id, source, env }) => [id, `${source.name}-value`, env]) ?? [];
    const env = { ...process.env, ...agent.env, ...options.env };
    for (const name of options.withheldEnv ?? []) delete env[name];
    for (const [, value, names] of secrets) for (const name of names) env[name] = value;
    const child = spawn(agent.command, agent.args ?? [], { cwd: options.cwd, env });
    let tail = "";
    child.stderr.on("data", (text) => (tail += text));
    const sent = sendAll(stream, child.stdout);
    child.on("close", async (code, signal) => {
      await sent;
      bytes(stream, Buffer.alloc(0));
      const lost = { kind: "error", name: "Error", message: "the connection is lost" };
      const params = agent.id === "lost" ? { process: id, error: lost } : { process: id, code, signal };
      say({ op: "notify", method: "process.exited", params });
    });
    processes.set(id, { child, tail: () => tail.trimEnd() });
    stdins.set(stream, child.stdin);
    const secretValues = secrets.length > 0 ? Object.fromEntries(secrets) : undefined;
    return { process: id, stream, pid: child.pid, stdio: agent.id !== "acp-only", secretValues };
  },
  "process.stderrTail": ({ process: id }) => processes.get(id).tail(),
  // Of the test: whether every process that was started has exited.
  "test.allGone": () =>
    [...processes.values()].every(({ child }) => child.exitCode !== null || child.signalCode !== null),
  // Why each cancelled call was.
  "test.cancelled": () => cancelled,
  "test.die": () => process.exit(1),
};

const nonsense = {
  "host.fs.readFile": 1,
  "host.fs.readFileBytes": { bytes: ["s3cret"] },
  "host.fs.exists": "yes",
  "host.fs.existsMany": [true],
  "host.exec": { code: "0", stdout: "s3cret", stderr: "" },
  "host.execStatus": 1.5,
};

async function hear({ op, id, method, params, reason, stream, bytes: count, error, value }) {
  if (op === "cancel") return void cancelled.push(reason);
  if (op === "taken") {
    const outlet = outlets.get(stream);
    outlet.room += count;
    return outlet.more();
  }
  if (op === "notify" && method === "process.kill") return void processes.get(params.process).child.kill(params.signal);
  if (op === "result") return asked.get(id).resolve(value);
  if (op === "error") return asked.get(id).reject(error);
  if (op !== "call") return;
  try {
    if (params.host === "odd" && method === "host.spawnAgent") {
      const started = methods[method](params);
      return say({ op: "result", id, value: { ...started, secretValues: "s3cret" } });
    }
    const value = params.host === "odd" ? nonsense[method] : await methods[method](params);
    say({ op: "result", id, value });
  } catch (error) {
    say({ op: "error", id, error: error.kind ? error : { kind: "error", name: error.name, message: error.message } });
  }
}

let input = Buffer.alloc(0);
process.stdin.on("data", (chunk) => {
  input = Buffer.concat([input, chunk]);
  while (input.length >= 5 && input.length >= 5 + input.readUInt32BE(0)) {
    const payload = input.subarray(5, 5 + input.readUInt32BE(0));
    const kind = input[4];
    input = input.subarray(5 + payload.length);
    if (kind === 0) void hear(JSON.parse(payload.toString()));
    else {
      const stream = payload.readUInt32BE(0);
      const stdin = stdins.get(stream);
      const count = payload.length - 4;
      if (count > 0) stdin.write(payload.subarray(4), () => say({ op: "taken", stream, bytes: count }));
      else stdin.end();
    }
  }
});
process.stdin.on("end", () => process.exit(0));
say({ op: "ready", protocol: 3 });
