#!/usr/bin/env node
/**
 * Prove that an unpacked Windows server bundle's daemon uses the native files it ships (#2413),
 * not only that they are there:
 *
 *   node tools/deploy/server-bundle-native-check.mjs DIR [--no-hooks]
 *
 * - `first_run_windows.node`: a store lock left by an earlier start of this machine, whose pid
 *   names a process that is running now, is cleared by the daemon. Only the boot identity the
 *   addon reads can show that holder is gone. The same lock from this start is left alone.
 *   With it, `orrery store carry-forward` also makes its owner-only copy of an old store and
 *   names it. Windows must have restarted since the backup slots were made, so the check makes
 *   them, dates them to the earlier start and runs it again (a real restart is
 *   windows-power-cut.yml's; the copies' access rules are windows-store-carryover.yml's).
 * - `hook_job.node` (#2073): with hooks opted into by the configuration, the daemon runs trusted
 *   command hooks in a Job Object: one through `shell: cmd` gets its event on stdin and its end is
 *   recorded as the job's (`observed`, `assurance: job`); one that leaves a process running is a failure and that process is ended.
 *   `--no-hooks` is for a bundle of a release line from before #2073, which must not have the file.
 * - `owned_fs.node`: the CLI starts without its "did not load" line, and prints it when the
 *   file is taken away, so the quiet start means the addon loaded.
 *
 * Run it as a standard user (server-bundle-native-check.ps1 does): files an elevated account makes
 * belong to Administrators, which the private-copy check refuses.
 *
 * DIR is the bundle's top-level directory, left as it was found. Exits 0 when every check passes.
 */
import { spawn, spawnSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { createServer } from "node:net";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { hostname, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const NATIVE = join("native", "diagnostics", "win32-x64");
const NOT_LOADED = "owned_fs.node did not load";
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

/** The name packages/store/src/file-lock.ts gives a holder's token: pid, start and machine. */
export function lockToken({ bootCount, machine }, pid, host = hostname()) {
  const boot = bootCount.toString(16).padStart(32, "0");
  const tag = createHash("sha256").update(`${machine.toLowerCase()}\n${host}`).digest("hex").slice(0, 16);
  return { name: `owner.${pid}.${boot}-${tag}-${randomUUID()}.json`, machine: tag };
}

/** Start the daemon on a store whose format lock is held by `identity`'s start: whether it clears it. */
async function clearsLock({ node, entry, env, workspace, identity, waitMs }) {
  const lock = join(workspace, ".orrery", ".store-format.lock");
  mkdirSync(lock, { recursive: true });
  // This process is the holder's pid: alive, so a pid probe alone never clears the lock.
  const token = lockToken(identity, process.pid);
  const holder = { pid: process.pid, at: Date.now(), host: hostname(), machine: token.machine };
  writeFileSync(join(lock, token.name), JSON.stringify(holder));
  const child = spawn(node, [entry, "--cwd", workspace, "serve", "--port", "0"], {
    env,
    stdio: ["ignore", "ignore", "pipe"],
  });
  let stderr = "";
  child.stderr.on("data", (chunk) => (stderr = (stderr + chunk).slice(-4096)));
  let ended = false;
  const exit = new Promise((done) => {
    child.once("exit", done);
    child.once("error", (error) => {
      stderr += error.message;
      done();
    });
  }).then(() => (ended = true));
  try {
    const deadline = Date.now() + waitMs;
    while (Date.now() < deadline) {
      if (!existsSync(join(lock, token.name))) return true;
      if (ended) throw new Error(`the daemon exited while the lock was held:\n${stderr}`);
      await sleep(100);
    }
    return false;
  } finally {
    if (!ended) child.kill("SIGKILL");
    await Promise.race([exit, sleep(10_000)]);
  }
}

/** Carry a store from before 0.7 forward with the bundle's CLI, as a restart after its slots were made. */
function carriesStore({ node, entry, env, workspace, bootCount }) {
  const store = join(workspace, ".orrery");
  mkdirSync(join(store, "runs"), { recursive: true });
  writeFileSync(join(store, ".workspace-identified"), "1\n");
  const created = {
    id: "evt_0",
    seq: 0,
    runId: "run_old",
    at: "2026-01-02T03:04:00.000Z",
    type: "run.created",
    payload: { workflowId: "review", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
  };
  writeFileSync(join(store, "runs", "run_old.jsonl"), `${JSON.stringify(created)}\n`);
  const carry = () => {
    const args = [entry, "--cwd", workspace, "store", "carry-forward"];
    const result = spawnSync(node, args, { encoding: "utf8", env, timeout: 60_000 });
    return { status: result.status, text: `${result.stdout}${result.stderr}` };
  };
  const first = carry();
  const backups = join(store, "format-backups");
  const slots = existsSync(backups) ? readdirSync(backups).map((name) => join(backups, name)) : [];
  if (first.status === 0 || slots.length !== 2)
    throw new Error(`carry-forward made ${slots.length} private backup slots, not 2: ${first.text}`);
  for (const slot of slots) {
    // In place, the same length: the slot is bound to its file, and only its start changes.
    const text = readFileSync(slot, "utf8");
    const now = `"createdBoot":${bootCount}`;
    if (!text.includes(now)) throw new Error(`${slot} does not record this start: ${text.slice(0, 400)}`);
    writeFileSync(slot, text.replace(now, `"createdBoot":${bootCount - 1}`.padEnd(now.length)));
  }
  const second = carry();
  if (second.status !== 0 || !/^carried .* forward from unmarked /m.test(second.text))
    throw new Error(`carry-forward did not carry the store: ${second.text}`);
}

const freePort = () =>
  new Promise((done, fail) => {
    const server = createServer();
    server.once("error", fail);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => done(port));
    });
  });

const alive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

/**
 * Trust two command hooks through the CLI and run each once through a daemon (`orrery hooks test`),
 * expecting its end `verified` in `route`. On Windows the first goes through `shell: cmd`; elsewhere
 * (this script's own test) through `sh`.
 */
export async function runsHooks({ node, entry, env, scratch, route = "job-object" }) {
  const windows = process.platform === "win32";
  // Outside the workspace: a hook's program is never in a directory agents can write.
  const programs = join(scratch, "hook-programs");
  const workspace = join(scratch, "hook-workspace");
  mkdirSync(programs, { recursive: true });
  mkdirSync(workspace, { recursive: true });
  const seen = join(programs, "seen.json");
  const left = join(programs, "left.json");
  const answers = join(programs, windows ? "answers.cmd" : "answers.sh");
  // `findstr "^"` copies its stdin line by line.
  writeFileSync(answers, windows ? '@echo off\r\nfindstr "^" > "%~1"\r\n' : 'cat > "$1"\n');
  const leaves = join(programs, "leaves.mjs");
  writeFileSync(
    leaves,
    `import { spawn } from "node:child_process";
import { writeFileSync } from "node:fs";
const child = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], { stdio: "ignore", detached: true });
writeFileSync(process.argv[2], JSON.stringify({ pid: child.pid }));
child.unref();
`,
  );
  const event = "daemon.started";
  const config = {
    version: 3,
    experimental: { hooks: true },
    hooks: {
      list: [
        { id: "answers", event, command: { program: answers, shell: windows ? "cmd" : "sh", args: [seen] } },
        { id: "leaves", event, command: { program: leaves, interpreter: node, args: [left] } },
      ],
    },
  };
  writeFileSync(join(workspace, "orrery.config.yaml"), JSON.stringify(config));
  const fixture = join(programs, "fixture.json");
  writeFileSync(
    fixture,
    JSON.stringify({ event: { version: 1, name: event, at: "2026-01-02T03:04:00.000Z", payload: {} } }),
  );

  const port = String(await freePort());
  const child = spawn(node, [entry, "--cwd", workspace, "serve", "--port", port], {
    env,
    stdio: ["ignore", "ignore", "pipe"],
  });
  let stderr = "";
  child.stderr.on("data", (chunk) => (stderr = (stderr + chunk).slice(-4096)));
  const exit = new Promise((done) => {
    child.once("exit", done);
    child.once("error", done);
  });
  const hooks = (...args) => {
    const result = spawnSync(node, [entry, "--cwd", workspace, "hooks", ...args, "--port", port, "--json"], {
      encoding: "utf8",
      env,
      timeout: 60_000,
    });
    let answer;
    try {
      answer = JSON.parse(result.stdout);
    } catch {
      answer = undefined;
    }
    return { answer, said: `exit ${result.status}: ${result.stdout}${result.stderr}\nthe daemon: ${stderr}` };
  };
  try {
    const deadline = Date.now() + 45_000;
    while (hooks("list").answer?.hooks?.length !== 2) {
      if (Date.now() > deadline) throw new Error(`the daemon does not list its hooks: ${hooks("list").said}`);
      await sleep(200);
    }
    const run = (ref) => {
      const { answer, said } = hooks("trust", ref);
      if (!answer?.review) throw new Error(`${ref} was not shown for trust: ${said}`);
      const { definitionDigest, programDigest, interpreterPath } = answer.review;
      const trusted = hooks(
        "trust",
        ref,
        ...["--definition", definitionDigest, "--program", programDigest, "--interpreter", interpreterPath],
      );
      if (trusted.answer?.trusted !== true) throw new Error(`${ref} was not trusted: ${trusted.said}`);
      return hooks("test", ref, "--fixture", fixture, "--yes");
    };
    // A Job Object's end counts, and is recorded as job-scoped; a pid namespace's is verified.
    const end = route === "job-object" ? { completion: "observed", assurance: "job" } : { completion: "verified" };
    const expected = (ref, { answer, said }, want) => {
      for (const [key, value] of Object.entries({ ...want, ...end, containment: route }))
        if (answer?.[key] !== value) throw new Error(`${ref} did not end with ${key} ${value}: ${said}`);
    };
    expected("daemon/answers", run("daemon/answers"), { outcome: "ok", decision: "continue", exitCode: 0 });
    if (JSON.parse(readFileSync(seen, "utf8")).event !== event)
      throw new Error("the hook did not get its event on stdin");
    expected("daemon/leaves", run("daemon/leaves"), { outcome: "failed", reasonCode: "left-running" });
    // In a pid namespace the pid is not one of this process's.
    if (route !== "pid-namespace" && alive(JSON.parse(readFileSync(left, "utf8")).pid))
      throw new Error("what the hook left running was not ended");
  } finally {
    child.kill("SIGKILL");
    await Promise.race([exit, sleep(10_000)]);
  }
}

export async function checkNative(dir, { hooks = true } = {}, say = (line) => process.stdout.write(`${line}\n`)) {
  const inside = JSON.parse(readFileSync(join(dir, "orrery-server.json"), "utf8"));
  const node = join(dir, inside.node);
  const entry = join(dir, inside.entry);
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("ORRERY_")));
  // The caller reads `hooks` from the release's source; a bundle that disagrees is refused.
  if (existsSync(join(dir, NATIVE, "hook_job.node")) !== hooks)
    throw new Error(hooks ? "the bundle has no hook_job.node" : "the bundle has hook_job.node: check its hooks too");
  const run = (args) => {
    const result = spawnSync(node, args, { encoding: "utf8", env, timeout: 60_000 });
    if (result.status !== 0) throw new Error(`exited ${result.status ?? result.signal}: ${result.stderr}`);
    return result;
  };

  const program =
    "const a = require(process.argv[1]);" +
    'console.log(JSON.stringify({ bootCount: a.call("bootcount", "", null), machine: a.call("host", "", null) }))';
  const now = JSON.parse(run(["-e", program, join(dir, NATIVE, "first_run_windows.node")]).stdout);
  if (!Number.isInteger(now.bootCount) || now.bootCount < 1)
    throw new Error(`Windows' boot counter is ${now.bootCount}`);

  // The long name: a runner's temporary directory is an 8.3 one (RUNNER~1), which the addon refuses.
  const scratch = mkdtempSync(join(realpathSync.native(tmpdir()), "orrery-bundle-native-"));
  try {
    const at = (name, bootCount, waitMs) =>
      clearsLock({ node, entry, env, workspace: join(scratch, name), identity: { ...now, bootCount }, waitMs });
    const [earlier, same] = await Promise.all([
      at("earlier", now.bootCount - 1, 45_000),
      at("same", now.bootCount, 15_000),
    ]);
    if (!earlier) throw new Error("the daemon did not clear a lock left by an earlier start of this machine");
    if (same) throw new Error("the daemon cleared a lock whose holder is running");
    say("a lock from an earlier start is cleared; one from this start is not");
    carriesStore({ node, entry, env, workspace: join(scratch, "old"), bootCount: now.bootCount });
    say("an old store is carried forward with its private copy");
    if (hooks) {
      await runsHooks({ node, entry, env, scratch });
      say("command hooks run in a Job Object, and what one leaves running is ended");
    } else say("command hooks not checked: this release does not run them on Windows");
  } finally {
    rmSync(scratch, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }

  const owned = join(dir, NATIVE, "owned_fs.node");
  if (run([entry, "--version"]).stderr.includes(NOT_LOADED)) throw new Error("owned_fs.node did not load");
  const aside = `${owned}.aside`;
  renameSync(owned, aside);
  try {
    if (!run([entry, "--version"]).stderr.includes(NOT_LOADED))
      throw new Error("the CLI does not say that owned_fs.node is missing, so its loading is not shown");
  } finally {
    renameSync(aside, owned);
  }
  say("owned_fs.node loads from the bundle");
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const [dir, flag, ...rest] = process.argv.slice(2);
    if (!dir || (flag !== undefined && flag !== "--no-hooks") || rest.length > 0)
      throw new Error("usage: server-bundle-native-check.mjs DIR [--no-hooks]");
    await checkNative(resolve(dir), { hooks: flag === undefined });
  } catch (error) {
    console.error(`server-bundle-native-check: ${error instanceof Error ? error.message : error}`);
    process.exitCode = 1;
  }
}
