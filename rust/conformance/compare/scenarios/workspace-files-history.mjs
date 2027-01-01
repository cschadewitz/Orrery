/**
 * What is remembered of the files of a run's workspace (`files.stat`, `files.read` and `files.list`, flag
 * `remote-files`): files that are written, moved, linked and removed again and again, the same bytes in several of
 * them, callers who have a version and ask whether there is another, pieces of old versions, values that become
 * protected in between, and copies that go. Everything is made up, one step after the other, the same for both daemons.
 *
 * Then what must hold whatever the moment: nobody is told of an older version than there was when they asked, however
 * many ask, and a list has nothing from outside, however fast its folders are swapped. And files whose times no
 * calendar has.
 *
 * `ORRERY_COMPARE_SEED=<n>` makes up something else, `STEPS=<n>` more of it.
 */
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  truncateSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { workflowOf } from "../agents.mjs";
import { chance } from "../chance.mjs";
import { SSHD, startHosts } from "../ssh.mjs";
import { storedLog, storesOf } from "../stores.mjs";
import { needsLinux } from "../systems.mjs";

export const about = "files of a run's workspace that change all the time: which version is sent, and to whom";
export const env = { ORRERY_INCUBATING: "remote-files" };
export const programs = [SSHD];

const AGENT = fileURLToPath(new URL("../asking-agent.mjs", import.meta.url));
/** Few enough to be over before a copy of an old version goes for its age, two minutes after it was last used. */
const STEPS = Number(process.env.STEPS ?? 800);
const WHEN = "2026-01-02T03:04:05Z";
const OUTSIDE = "This is outside of the workspace.\n";
const PHRASE = "sëcret-hunter2-value";
const LATER = ["opensesame", "elsewhere", "two"];

const sha256 = (body) => createHash("sha256").update(body).digest("hex");
/** A hash in pairs: as one word it would be taken for one that is new on each run, and only be paired. */
const spelled = (hash) => hash.replace(/..(?=.)/g, "$&:");
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const git = (cwd, ...args) =>
  execFileSync("git", ["-c", "user.name=Compare", "-c", "user.email=compare@example.invalid", ...args], {
    cwd,
    encoding: "utf8",
    stdio: "pipe",
    env: { ...process.env, GIT_AUTHOR_DATE: WHEN, GIT_COMMITTER_DATE: WHEN, GIT_CONFIG_GLOBAL: "/dev/null" },
  }).trim();

const PNG = Buffer.from("\x89PNG\r\n\x1a\n", "latin1");
const BODIES = [
  ...["one\n", "two, which is longer\n", "", "the same elsewhere\n", "ONE\n", `a ${PHRASE} in it\n`, "nothing more"],
  ...["password: opensesame\n", Buffer.concat([Buffer.from([0, 1]), Buffer.from("opensesame")]), "é\u0301 日本\n"],
  ...[Buffer.concat([PNG, Buffer.from("a picture")]), Buffer.from("caf\xe9", "latin1"), "long ".repeat(300_000)],
].map((body) => Buffer.from(body));
const NAMES = ["a.txt", "b.md", "deep/c.json", "d.png", "deep/er/e.bin", "kept.txt"];

const workflow = {
  ...workflowOf("works", { one: { type: "agent", agent: { id: "worker" }, prompt: "Please play nothing" } }),
  inputSchema: { fields: { phrase: { type: "string", required: true, sensitive: true } } },
};

let hosts;

export async function prepare(workspace, home) {
  needsLinux("only there can a host show that what it opened is in the workspace");
  hosts = await startHosts(home);
  const inside = (path) => join(workspace, path);
  writeFileSync(inside("works.yaml"), JSON.stringify(workflow, undefined, 2));
  writeFileSync(inside("plays.json"), JSON.stringify({ nothing: [] }));
  const worker = {
    ...{ id: "worker", name: "Works", type: "acp", hostId: "local" },
    ...{ command: process.execPath, args: [AGENT, inside("plays.json")] },
  };
  const config = inside("orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^hosts:\n(?: .*\n)+/m, `hosts: ${JSON.stringify(hosts.hosts)}\n`)
      .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(worker)}\n`)
      .replace(/^workflows:\n/m, `workflows:\n  - ${inside("works.yaml")}\n`),
  );
}

export async function session(given) {
  // Where a file may have a time that no calendar has, if this machine has such a place.
  const far = mkdtempSync(join(existsSync("/dev/shm") ? "/dev/shm" : tmpdir(), "orrery-compare-"));
  const swapping = [];
  try {
    await play({ ...given, far, swapping });
  } finally {
    for (const child of swapping) child.kill("SIGKILL");
    await hosts.close();
    rmSync(far, { recursive: true, force: true });
  }
}

async function play({ start, cli, workspace, home, record, far, swapping }) {
  // Beside the workspace, so that git's own files, which hold the time and place of others, are not compared.
  const beside = (path) => join(dirname(workspace), path);
  const tree = beside("tree");
  const at = (path) => join(tree, path);
  mkdirSync(at("deep/er"), { recursive: true });
  mkdirSync(beside("outside"));
  writeFileSync(beside("outside/there.txt"), OUTSIDE);
  for (const name of NAMES) writeFileSync(at(name), BODIES[0]);
  git(tree, "init", "--quiet", "--initial-branch", "main");
  git(tree, "add", "--all");
  git(tree, "commit", "--quiet", "--message", "The first.");
  const base = git(tree, "rev-parse", "HEAD");

  const issue = async (name, ...options) => {
    const { token } = JSON.parse(await cli(["auth", "issue", name, "--preset", "client", ...options, "--json"]));
    return { name, token };
  };
  const [alice, bob] = [await issue("alice"), await issue("bob")];

  // ---------------------------------------------------------------- runs, and where they are said to have worked

  let daemon = await start();
  const worktree = { provider: "git-worktree", repo: beside("repo") };
  const wanted = {
    hers: { someone: alice, place: { cwd: tree, ...worktree } },
    again: { someone: alice, place: { cwd: tree } },
    his: { someone: bob, place: { cwd: tree, ...worktree } },
    box: { someone: alice, place: { cwd: tree, hostId: "box", ...worktree } },
    far: { someone: alice, place: { cwd: beside("far") } },
    "far away": { someone: alice, place: { cwd: beside("far"), hostId: "box" } },
  };
  for (const run of Object.values(wanted)) {
    const call = { workflowId: "works", vars: { phrase: PHRASE } };
    const { runId } = (await daemon.call("runs.start", call, { as: run.someone.token })).result;
    const over = ({ run: { status } }) => ["failed", "succeeded"].includes(status);
    await daemon.until("runs.get", { runId }, over);
    run.runId = runId;
  }
  await daemon.stop();
  symlinkSync(far, beside("far"));
  writeFileSync(join(far, "a.txt"), "a");
  git(far, "init", "--quiet", "--initial-branch", "main");
  git(far, "commit", "--quiet", "--allow-empty", "--message", "The first.");
  const farBase = git(far, "rev-parse", "HEAD");
  const baseOf = { far: farBase, "far away": farBase, again: undefined };
  for (const [name, { runId, place }] of Object.entries(wanted)) {
    const baseCommit = name in baseOf ? baseOf[name] : base;
    const said = { ...place, ...(baseCommit && { rootProvisioning: { runId, baseCommit } }) };
    const log = storedLog(workspace, runId);
    log.write(
      log.lines.map((line) => {
        const event = JSON.parse(line);
        if (event.type === "run.created") Object.assign(event.payload.workspace, said);
        if (event.type === "agent.session.opened")
          Object.assign(event.payload, { cwd: place.cwd, hostId: place.hostId ?? "local" });
        return JSON.stringify(event);
      }),
    );
  }
  daemon = await start();

  const post = async (someone, method, params) => {
    const { status, body } = await daemon.exchange({
      headers: { "content-type": "application/json", authorization: `Bearer ${someone.token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return { status, body };
  };
  const legible = (value) =>
    JSON.parse(
      JSON.stringify(value ?? null, (key, inner) => {
        if (key === "contentHash" && typeof inner === "string") return spelled(inner);
        if (key === "data" && typeof inner === "string") return Buffer.from(inner, "base64").toString("latin1");
        // A cursor is another on each run, and when a file was written is the moment's.
        return key === "nextCursor" ? "there is one" : key === "at" ? undefined : inner;
      }),
    );

  // ---------------------------------------------------------------- one step after the other

  const { below, one, maybe } = chance();
  const { execution } = storesOf(workspace);
  const cache = join(home, ".cache/orrery/workspace-files");
  /** The names of the copies there are, once a moment has passed without a change. */
  const copies = async () => {
    const [folder] = existsSync(cache) ? readdirSync(cache) : [];
    const look = () => (folder ? readdirSync(join(cache, folder)).sort() : []);
    for (let before = look(), same = 0; ;) {
      await wait(10);
      const now = look();
      same = now.join() === before.join() ? same + 1 : 0;
      before = now;
      if (same === 3) return now.map((name) => ({ name, file: join(cache, folder, name) }));
    }
  };

  const runs = ["hers", "again", "his", "box"];
  const ways = (name) => [name, name, name, name, name, `./${name}`, at(name), `deep/../${name}`];
  const refs = runs.flatMap((run) =>
    NAMES.flatMap((name) =>
      [...new Set(ways(name))].map((path) => ({ run, ref: { kind: "workspace", runId: wanted[run].runId, path } })),
    ),
  );
  /** Every version that was described, and to whom as what. */
  const described = [];
  let cursors = [];
  const secrets = [...LATER];
  const put = (name, body) => {
    // In one move, so that no look finds half of it.
    mkdirSync(dirname(at(name)), { recursive: true });
    writeFileSync(at("new-one"), body);
    rmSync(at(name), { recursive: true, force: true });
    renameSync(at("new-one"), at(name));
  };
  const short = (value) => JSON.stringify(value).slice(0, 100);

  const DOES = {
    write: () => {
      const [name, n] = [one(NAMES), below(BODIES.length)];
      put(name, BODIES[n]);
      return `${name} is body ${n}`;
    },
    append: () => {
      const name = one(NAMES);
      if (!existsSync(at(name))) return `there is no ${name}`;
      try {
        writeFileSync(at(name), "x", { flag: "a" });
      } catch (error) {
        return `${name}: ${error.code}`;
      }
      return `${name} is longer`;
    },
    move: () => {
      const [from, to] = [one(NAMES), one(NAMES)];
      if (from === to || !existsSync(at(from))) return `${from} stays`;
      rmSync(at(to), { recursive: true, force: true });
      renameSync(at(from), at(to));
      return `${from} is ${to}`;
    },
    remove: () => {
      const name = one(NAMES);
      rmSync(at(name), { recursive: true, force: true });
      return `${name} is gone`;
    },
    link: () => {
      const [name, target] = [
        one(NAMES),
        one([at("kept.txt"), at("a.txt"), beside("outside/there.txt"), tree, "nothing"]),
      ];
      if (target === at(name)) return "no link to itself";
      rmSync(at(name), { recursive: true, force: true });
      symlinkSync(target, at(name));
      return `${name} is a link to ${target}`;
    },
    stat: async () => {
      const { run, ref } = one(refs);
      const mine = described.filter((other) => other.ref === ref).map(({ hash }) => hash);
      const known = one([
        undefined,
        ...(mine.length ? [mine.at(-1), mine.at(-1), mine.at(-1), one(mine)] : []),
        ...(described.length ? [one(described).hash] : []),
        ...[sha256(one(BODIES)), sha256(OUTSIDE)],
      ]);
      const params = { ref, ...(known && { knownHash: known }) };
      const { status, body } = await post(wanted[run].someone, "files.stat", params);
      const hash = body?.result?.file?.contentHash;
      if (hash) described.push({ run, ref, hash, size: body.result.file.size });
      return [`${run}: ${ref.path}${known ? ` for who has ${known.slice(0, 6)}` : ""}`, { status, body }];
    },
    read: async () => {
      if (described.length === 0) return "nothing was described yet";
      const newer = described.slice(-30);
      const { ref, hash, size, run } = one(maybe(0.8) ? newer : described);
      // By the ref that was told of it, or by another.
      const target = maybe(0.8) ? { run, ref } : one(refs);
      const offset = one([0, 0, 1, below(size + 2), size]);
      const params = { ref: target.ref, contentHash: hash, offset, length: 1 + below(40) };
      const answer = await post(wanted[target.run].someone, "files.read", params);
      return [`${target.run}: ${target.ref.path} as ${hash.slice(0, 6)} from ${offset}`, answer];
    },
    uncopy: async () => {
      const there = await copies();
      if (there.length === 0) return "there is no copy";
      const { file } = one(there);
      if (maybe(0.5)) rmSync(file);
      else truncateSync(file, 1);
      return "a copy is spoiled";
    },
    look: async () => (await copies()).map(({ name }) => (/^[0-9a-f]{64}$/.test(name) ? spelled(name) : name)),
    protect: async () => {
      const secret = secrets.shift();
      if (secret === undefined) return "nothing more to protect";
      const run = one(runs);
      await execution.addSensitivity(wanted[run].runId, { sensitiveNames: [], secrets: [secret] });
      return `${run} protects ${secret}`;
    },
    list: async () => {
      const on = cursors.length && maybe(0.6) ? one(cursors) : { run: one(runs) };
      const limit = 1 + below(6);
      const params = { runId: wanted[on.run].runId, limit, ...(on.cursor && { cursor: on.cursor }) };
      const answer = await post(wanted[on.run].someone, "files.list", params);
      const cursor = answer.body?.result?.nextCursor;
      if (cursor) cursors = [...cursors.slice(-8), { run: on.run, cursor }];
      return [`${on.run} by ${limit}${on.cursor ? ", further on" : ""}`, answer];
    },
  };
  const OFTEN = { write: 18, append: 4, move: 4, remove: 4, link: 4, stat: 38, read: 20, uncopy: 2, look: 2, list: 8 };
  const does = Object.entries(OFTEN).flatMap(([what, share]) => Array.from({ length: share }, () => what));
  for (let n = 1; n <= STEPS; n++) {
    const what = n % Math.ceil(STEPS / (LATER.length + 1)) === 0 ? "protect" : one(does);
    const did = await DOES[what]();
    const [named, answer] = Array.isArray(did) && typeof did[0] === "string" && did.length === 2 ? did : [what, did];
    record(`${n}, ${what}: ${short(named)}`, legible(answer));
    // Which of two versions was used last is told by a clock of milliseconds.
    await wait(2);
  }
  record("the copies after all of it", legible(await DOES.look()));

  // ---------------------------------------------------------------- never one from before the question

  for (const [run, rounds] of [
    ["hers", 60],
    ["box", 25],
  ]) {
    const { runId, someone } = wanted[run];
    const ref = { kind: "workspace", runId, path: "a.txt" };
    const versions = new Map();
    let newest = -1;
    let over = false;
    const wrong = [];
    const ask = async (knownHash) => {
      const from = newest;
      const { body } = await post(someone, "files.stat", { ref, ...(knownHash && { knownHash }) });
      const hash = body?.result?.file?.contentHash ?? body?.result?.contentHash;
      const version = versions.get(hash);
      const till = newest;
      // While it is replaced it may be taken for one that is not there. Nothing excuses that when it stays as it is.
      const excused = from < till && ["FILE_CHANGED", "FILE_NOT_FOUND"].includes(body?.error?.code);
      if (version === undefined ? !excused : version < from || version > till)
        wrong.push({ version: version ?? null, from, till, error: body?.error?.code ?? null });
      return hash;
    };
    const write = () => {
      const body = `version ${newest + 1} `.repeat(2_000);
      versions.set(sha256(body), newest + 1);
      put("a.txt", body);
      newest++;
    };
    write();
    const others = Array.from({ length: 6 }, async (_, n) => {
      for (let known; !over;) known = (await ask(n % 2 ? known : undefined)) ?? known;
    });
    for (let round = 0; round < rounds; round++) {
      write();
      await ask();
    }
    over = true;
    await Promise.all(others);
    record(`${run}: versions from before the question`, wrong);
  }

  // ---------------------------------------------------------------- a list of what is swapped meanwhile

  put("either", "Inside.\n");
  put("swing/there.txt", "Inside.\n");
  const script = `
    const fs = require("node:fs");
    process.chdir(${JSON.stringify(tree)});
    fs.symlinkSync("../outside", "swing-out");
    const still = new Int32Array(new SharedArrayBuffer(4));
    for (let i = 0; ; i++) {
      fs.symlinkSync("../outside/there.txt", "either-2");
      fs.renameSync("either-2", "either");
      fs.renameSync("swing", "swing-in");
      fs.renameSync("swing-out", "swing");
      if (i % 50 === 0) Atomics.wait(still, 0, 0, 5);
      fs.writeFileSync("either-2", "Inside.\\n");
      fs.renameSync("either-2", "either");
      fs.renameSync("swing", "swing-out");
      fs.renameSync("swing-in", "swing");
      if (i % 50 === 25) Atomics.wait(still, 0, 0, 5);
    }`;
  const child = spawn(process.execPath, ["-e", script], { stdio: "ignore" });
  swapping.push(child);
  for (const run of ["hers", "box"]) {
    const { runId, someone } = wanted[run];
    const answers = [];
    for (let round = 0; round < 30; round++)
      answers.push(...(await Promise.all([1, 2].map(() => post(someone, "files.list", { runId, limit: 200 })))));
    const entries = answers.flatMap(({ body }) => body?.result?.entries ?? []);
    const swung = entries.filter(({ ref: { path } }) => /^(either|swing)/.test(path));
    record(`${run}: a list while files are swapped`, {
      answers: answers.length,
      some: swung.length > 0,
      outside: entries.filter(({ ref: { path }, size }) => size === OUTSIDE.length || /outside/.test(path)),
      linked: swung.filter(({ ref: { path } }) => path.startsWith("swing-out")),
      errors: [...new Set(answers.flatMap(({ body }) => body?.error?.code ?? []))],
    });
  }
  child.kill("SIGKILL");
  await new Promise((resolve) => ((child.exitCode ?? child.signalCode) ? resolve() : child.once("exit", resolve)));

  // ---------------------------------------------------------------- times that no calendar has

  for (const [name, seconds] of Object.entries({
    ...{ near: "1767323045.678901", start: "0", before: "-1.5", last: "8640000000000", first: "-8640000000000" },
    ...{ far: "8640000000000.001", past: "-8640000000000.001", most: "9223372036854775807" },
    // Milliseconds of which 64 bits hold the last part only.
    ...{ around: "9223372036854775.808", twice: "18446744073709551.616" },
  })) {
    try {
      execFileSync("touch", ["-d", `@${seconds}`, join(far, `${name}.txt`)], { stdio: "ignore" });
    } catch {
      record(`no file of ${seconds}`, "its file system does not take it");
      continue;
    }
    for (const run of ["far", "far away"]) {
      const { runId } = wanted[run];
      const { status, body } = await post(alice, "files.list", { runId });
      const entries = body?.result?.entries;
      const its = entries?.find((entry) => entry.name === `${name}.txt`);
      record(`${run}: a list with a file of ${seconds}`, { status, error: body?.error, files: entries?.length, its });
      const ref = { kind: "workspace", runId, path: `${name}.txt` };
      record(`${run}: a file of ${seconds}`, legible(await post(alice, "files.stat", { ref })));
    }
  }
  record("what is no copy", legible((await DOES.look()).filter((name) => !name.includes(":"))));
  await daemon.stop();
  // From here on it is a matter of speed which of the old versions are still there.
  rmSync(cache, { recursive: true });
}
