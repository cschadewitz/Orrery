#!/usr/bin/env node
/**
 * TypeScript and Rust processes on one store at the same time: a command line and a daemon, or two daemons,
 * need not be written in the same language. Every job runs in two processes of each, started together, and
 * then each language must read the same store.
 *
 *   (cd rust && cargo build -p orrery-store --example shared_store)
 *   node --import tsx rust/conformance/shared-store.mjs                  every job
 *   node --import tsx rust/conformance/shared-store.mjs claims killed    some of them
 *   node --import tsx rust/conformance/shared-store.mjs --only node      TypeScript alone, or `--only rust`
 *
 * `--rounds <n>` changes how often each process writes (40), `--bin <path>` takes another build.
 */
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as pause } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual, parseArgs } from "node:util";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));
const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    bin: { type: "string", default: join(ROOT, "rust/target/debug/examples/shared_store") },
    rounds: { type: "string", default: "40" },
    only: { type: "string" },
  },
});
const rounds = Number(flags.rounds);
if (flags.only !== "node" && !existsSync(flags.bin))
  throw new Error(`${flags.bin} is missing: cargo build -p orrery-store --example shared_store`);

const RUN = "run_01JEXAMP1E0000000000000000";
const AT = "2026-12-01T00:00:00.000Z";
const running = new Set();

/** A process of `language`, waiting to start `job`. */
async function open(language, job, dir, name) {
  const args = [job, dir, name, String(rounds)];
  const writer = fileURLToPath(new URL("shared-store/writer.mjs", import.meta.url));
  const command = language === "node" ? [process.execPath, ["--import", "tsx", writer, ...args]] : [flags.bin, args];
  const child = spawn(...command, { cwd: ROOT, stdio: ["pipe", "pipe", "pipe"] });
  running.add(child);
  let errors = "";
  child.stderr.on("data", (text) => (errors += text));
  // A process that was killed no longer reads what it is told.
  child.stdin.on("error", () => {});
  const ended = new Promise((done) => child.once("close", (code, signal) => done({ code, signal })));
  void ended.then(() => running.delete(child));
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const opened = {
    name,
    async next() {
      const { value, done } = await lines.next();
      if (done) throw new Error(`${name} (${language}, ${job}) stopped with ${JSON.stringify(await ended)}: ${errors}`);
      return JSON.parse(value);
    },
    go: () => child.stdin.write("go\n"),
    async finish() {
      const answer = await opened.next();
      const { code, signal } = await ended;
      must(code === 0, `${name} ended with ${code ?? signal}: ${errors}`);
      return answer;
    },
    async kill() {
      child.kill("SIGKILL");
      await ended;
    },
  };
  must((await opened.next()) === "ready", `${name} is ready`);
  return opened;
}

const once = async (language, job, dir, name = `${language}-once`) => {
  const process = await open(language, job, dir, name);
  process.go();
  return process.finish();
};

function must(holds, what) {
  if (!holds) throw new Error(what);
}

function same(actual, expected, what) {
  if (isDeepStrictEqual(actual, expected)) return;
  const text = (value) => JSON.stringify(value)?.slice(0, 2_000);
  throw new Error(`${what}\n  found    ${text(actual)}\n  expected ${text(expected)}`);
}

const other = (language) => flags.only ?? (language === "node" ? "rust" : "node");
const languages = flags.only ? [flags.only] : ["node", "rust"];
const sorted = (list) => [...list].sort();
const upTo = (count) => [...Array(count).keys()];

/** Two processes of each language, all at once; their answers by name. */
async function together(job, dir) {
  const [a, b] = [languages[0], other(languages[0])];
  const names = [a, b, a, b].map((language, i) => [language, `${language}-${i}`]);
  const processes = await Promise.all(names.map(([language, name]) => open(language, job, dir, name)));
  for (const process of processes) process.go();
  const answers = await Promise.all(processes.map(async (process) => [process.name, await process.finish()]));
  return Object.fromEntries(answers);
}

/** What both languages read, which must be the same. */
async function read(dir) {
  const [first, ...more] = await Promise.all(languages.map((language) => once(language, "read", dir)));
  for (const reads of more) same(reads, first, "both languages read the same store");
  return first;
}

/** No number is missing or taken twice, and each writer's own events stand in the order it wrote them. */
function inOrder(events, written) {
  same(
    events.map((event) => event.seq),
    upTo(events.length),
    "every sequence number once",
  );
  same(new Set(events.map((event) => event.id)).size, events.length, "every id once");
  for (const [name, expected] of Object.entries(written))
    same(
      events
        .map((event) => /^(.+):(\d+)$/.exec(event.payload.update.text))
        .flatMap((m) => (m[1] === name ? [+m[2]] : [])),
      expected,
      `the events of ${name}, in order`,
    );
}

/**
 * What a person does by hand. A process killed between making a lock and naming itself in it leaves one
 * that names nobody, and neither language takes such a lock: "deliberately not automatically removed"
 * (packages/store/src/file-lock.ts). Any other lock is left for the next writer.
 */
function clearUnnamed(lock) {
  if (!existsSync(lock)) return;
  const names = readdirSync(lock);
  must(names.length <= 1, `one holder at most: ${names}`);
  if (names.some((name) => statSync(join(lock, name)).size > 0)) return;
  rmSync(lock, { recursive: true });
  console.log("       (cleared a lock that a killed process had not put its name in yet)");
}

const jobs = {
  /** Events, plan events and memory: each a log that a file lock numbers. */
  async appends(dir) {
    const seqs = await together("appends", dir);
    const names = Object.keys(seqs);
    const { events, plan, memory } = await read(dir);
    same(events.length, names.length * rounds, "every event was kept");
    inOrder(events, Object.fromEntries(names.map((name) => [name, upTo(rounds)])));
    for (const [name, own] of Object.entries(seqs))
      same(
        own,
        events.filter((event) => event.payload.update.text.startsWith(`${name}:`)).map((event) => event.seq),
        `${name} was told the numbers its events have`,
      );
    const all = sorted(names.flatMap((name) => upTo(rounds).map((n) => `${name}-${n}`)));
    const numbered = (log) => same(sorted(log.map((event) => event.seq)).length, all.length, "every record was kept");
    for (const log of [plan, memory]) {
      numbered(log);
      same(
        log.map((event) => event.seq),
        upTo(all.length),
        "every sequence number once",
      );
    }
    same(sorted(plan.map((event) => event.payload.requestId)), all, "every plan event was kept");
    same(sorted(memory.map((event) => event.payload.entry.text)), all, "every memory was kept");
  },

  /** One file that everyone rewrites, and one document that everyone counts up. */
  async documents(dir) {
    const counter = {
      ...{ id: "counter", title: "A request", body: "0", source: { kind: "api" }, labels: [], status: "new" },
      ...{ workItemIds: [], runIds: [], createdAt: AT, updatedAt: AT },
    };
    const { fileStores } = await import("@orrery/store");
    await fileStores(dir).requests.put(counter);
    const names = Object.keys(await together("documents", dir));
    const { requests } = await read(dir);
    const all = sorted(["counter", ...names.flatMap((name) => upTo(rounds).map((n) => `${name}-${n}`))]);
    same(sorted(requests.map((request) => request.id)), all, "every document was kept");
    const counted = requests.find((request) => request.id === "counter").body;
    same(counted, String(names.length * rounds), "no conditional write was lost");
  },

  /** Every process fails by itself when it is not alone with what it claimed. */
  async claims(dir) {
    const lost = Object.values(await together("claims", dir));
    must(
      lost.some((count) => count > 0),
      "nobody ever had to wait: the processes did not meet",
    );
    same((await read(dir)).claims, [], "every claim was released");
  },

  async leases(dir) {
    const lost = Object.values(await together("leases", dir));
    must(
      lost.some((count) => count > 0),
      "nobody ever had to wait: the processes did not meet",
    );
    same((await read(dir)).leases, [], "every lease was released");
  },

  /** A lease, two locks and a writer's registration, of a process that is killed: the other language takes them. */
  async killed(dir) {
    for (const language of [...languages, ...languages]) {
      const holder = await open(language, "hold", dir, `${language}-holder`);
      holder.go();
      same(await holder.next(), "held", `${language} holds it all`);
      const refused = await once(other(language), "look", dir);
      same(
        refused.writers.map((writer) => writer.purpose),
        ["held"],
        `${other(language)} sees that ${language} has the store open`,
      );
      await holder.kill();
      const started = Date.now();
      const taken = await once(other(language), "take", dir, `${other(language)}-successor`);
      same(taken, { owned: true, writers: 0 }, `${other(language)} takes over from ${language}`);
      must(Date.now() - started < 30_000, "at once, not after the lease has run out");
      const { claims, leases } = await read(dir);
      same({ claims, leases }, { claims: [], leases: [] }, "nothing is left");
    }
  },

  /** Processes that are killed while they append: whoever comes next goes on with a whole log. */
  async torn(dir) {
    for (const [round, language] of [...languages, ...languages, ...languages].entries()) {
      const processes = await Promise.all(
        [language, other(language)].map((each, i) => open(each, "append-until-killed", dir, `${each}-${round}-${i}`)),
      );
      for (const process of processes) process.go();
      for (const process of processes) same(await process.next(), "running", "it appends");
      await processes[0].kill();
      await pause(50);
      await processes[1].kill();
      clearUnnamed(join(dir, "runs", `${RUN}.jsonl.lock`));
    }
    const { events } = await read(dir);
    const written = {};
    for (const event of events) {
      const [, name, n] = /^(.+):(\d+)$/.exec(event.payload.update.text);
      (written[name] ??= []).push(Number(n));
    }
    // What a killed writer had begun may be missing, but nothing before it.
    inOrder(events, Object.fromEntries(Object.entries(written).map(([name, own]) => [name, upTo(own.length)])));
    must(readFileSync(join(dir, "runs", `${RUN}.jsonl`), "utf8").endsWith("\n"), "the log ends with a whole line");
  },

  /** Who has the store open, and a change of its format: each language must respect the other's. */
  async writers(dir) {
    for (const language of languages) {
      const holder = await open(language, "register", dir, `${language}-daemon`);
      holder.go();
      same(await holder.next(), "registered", "it is registered");
      const seen = await Promise.all(languages.map((each) => once(each, "look", dir)));
      for (const look of seen) {
        same(look.switching, false, "no switch is announced");
        same(look.refused, null, "another writer may register");
        const daemon = look.writers.filter((writer) => writer.purpose === "daemon");
        same(daemon.length, 1, `the ${language} writer is seen`);
        same(
          daemon,
          seen[0].writers.filter((writer) => writer.purpose === "daemon"),
          "in the same words",
        );
      }
      holder.go();
      same(await holder.next(), "switching", "it announces a switch");
      const during = await Promise.all(languages.map((each) => once(each, "look", dir)));
      for (const look of during) {
        same(look.switching, true, `the switch by ${language} is seen`);
        must(look.refused, "a writer may not register during a switch");
        same(look.refused, during[0].refused, "for the same reason");
      }
      holder.go();
      same(await holder.finish(), "done", "it is done");
    }
  },
};

for (const signal of ["SIGINT", "SIGTERM"])
  process.once(signal, () => {
    for (const child of running) child.kill("SIGKILL");
    process.exit(1);
  });

const chosen = positionals.length > 0 ? positionals : Object.keys(jobs);
let failed = 0;
for (const name of chosen) {
  if (!jobs[name]) throw new Error(`no job "${name}"; there are ${Object.keys(jobs).join(", ")}`);
  const work = mkdtempSync(join(tmpdir(), "orrery-shared-store-"));
  const dir = join(work, "store");
  mkdirSync(dir);
  const started = Date.now();
  try {
    await jobs[name](dir);
    console.log(`ok     ${name} (${Date.now() - started} ms)`);
    rmSync(work, { recursive: true, force: true });
  } catch (error) {
    failed++;
    console.log(`FAILED ${name}: ${error.message}\n  the store: ${dir}`);
    for (const child of running) child.kill("SIGKILL");
  }
}
process.exitCode = failed > 0 ? 1 : 0;
