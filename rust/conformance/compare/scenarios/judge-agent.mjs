/** Rules in plain words, judged by one of the person's own agents over ACP: whatever it says is advice. */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { TURNING } from "../judging-agent.mjs";
import { writeProgram } from "../stand-in-program.mjs";
import { needsPosix } from "../systems.mjs";
import { AGENTS, bench, prepare as judged } from "./judge.mjs";
import { at, command } from "./permissions.mjs";

export const about = "a judge that is an agent of one's own, over ACP: what it is asked, and what it may say and do";

const JUDGING = fileURLToPath(new URL("../judging-agent.mjs", import.meta.url));
/** Whatever else a verdict can be is in the scenario `judge`: once there is a text, both are read alike. */
const VERDICTS = ["covered", "not", "unsure", "mixed", "misfit", "other-request", "fenced", "spaced", "prose", "empty"];
/** These are played alone: one ends late, and the others never answer by themselves. */
const ALONE = ["turn-stays", "turn-silent", "turn-waits"];
const ANSWERS = [...VERDICTS, ...TURNING.filter((name) => !ALONE.includes(name))];

const claude = { driver: "claude-agent-sdk" };
const like = (id, more, ...ways) => ways.map((way) => [`${id}${way}`, { ...more, env: { JUDGING: way } }]);
/** The agents that judge, of which each step names one. */
const JUDGES = {
  own: {},
  claude,
  ...Object.fromEntries(like("", {}, "silent", "closed", "signed-out", "dies")),
  ...Object.fromEntries(like("claude-", claude, "silent", "deaf", "dies", "tools", "plugins", "unsaid")),
  argued: { args: ["--fast"], env: { ANSWER_API_KEY: "sk-of-the-agent", GREETING: "hello" } },
  secret: { env: { WORD: { secret: "word" } } },
  missing: { command: "/nowhere/judge" },
  "claude-missing": { ...claude, command: "/nowhere/claude" },
  codex: { driver: "codex-app-server" },
};

export function prepare(workspace, home) {
  needsPosix("no judge is asked on Windows, where its budget is not kept yet (#947)");
  // Not below `home`, whose files are compared by their names.
  const dir = join(home, "../judges");
  for (const name of ["asked", "probed", "tmp"]) mkdirSync(join(dir, name), { recursive: true });
  const program = join(home, "judging");
  writeProgram(program, JUDGING, dir);
  const judges = Object.entries(JUDGES).map(([id, said]) => [id, { command: program, args: [], ...said }]);
  const more = (inside) => {
    const read = (name) => ({ read: inside(`judged/play-${name}.md`) });
    const write = (name) => ({ write: inside(`judged/play-${name}.md`), content: "Written.\n" });
    // Until the judges are ready, or have failed: whether they are is a matter of speed otherwise.
    const rest = { wait: join(dir, "waits") };
    const plays = {
      turns: ANSWERS.map(read),
      ...Object.fromEntries(ALONE.map((name) => [name, [read(name), read("covered")]])),
      ready: [rest, read("covered")],
      some: [...["covered", "not"].map(read), write("covered"), { ask: command("echo play-covered") }],
      kinds: [
        ...["covered", "turn-tool"].map(write),
        ...["npm test", "echo play-not", "echo play-turn-asks"].map((words) => ({ ask: command(words) })),
        { ask: { kind: "search", title: "Search", ...at(inside("judged/play-covered.md")) } },
        { ask: { kind: "edit", title: "Edit outside", ...at("/srv/other/play-covered.md") } },
        { ask: { kind: "fetch", title: "Fetch https://registry.npmjs.org/play-covered" } },
        { ask: { kind: "other", title: "notes: search", rawInput: { query: "play-covered" } } },
        read("covered"),
      ],
    };
    return Object.fromEntries(Object.entries(plays).map(([name, actions]) => [name, [...actions, rest]]));
  };
  judged(workspace, home, more, { ...AGENTS, ...Object.fromEntries(judges) }, [...ANSWERS, ...ALONE]);
}

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** What a judge that says nothing is given. It has to have started by then, or it was never asked. */
export const SILENT_MS = 4_000;

/** What a judge's process wrote down, without what is drawn for each one. */
const shown = ({ started: { cwd, pid: _, variables, ...started }, told }) => {
  const ids = new Map();
  const entries = told.flatMap(({ told }) => told ?? []);
  for (const entry of entries) {
    if (entry.type !== "control_request") continue;
    ids.set(entry.request_id, `request ${ids.size + 1}`);
    entry.request_id = ids.get(entry.request_id);
  }
  // The last two are of the shell script by which a comparison proves that the Rust program ran.
  const chosen = /^(ORRERY_(DAEMON_IMPL|DAEMON_BIN|PANIC_LOG|INCUBATING)|PWD|SHLVL)$/;
  const known = variables.filter((name) => !chosen.test(name));
  const all = { ...started, in: cwd.replace(/[^-]*$/, ""), variables: known, told: entries };
  return JSON.parse(JSON.stringify(all).replaceAll(cwd, "/its/own/directory"));
};

/** Whether a process with the number of this one runs. */
const runs = ({ started: { pid } }) => {
  try {
    // One that has ended and that nobody has waited for is a "Z" to both.
    if (process.platform !== "linux")
      return !execFileSync("ps", ["-o", "stat=", "-p", pid], { encoding: "utf8" }).startsWith("Z");
    return !/^\d+ \(.*\) Z/.test(readFileSync(`/proc/${pid}/stat`, "utf8"));
  } catch {
    return false;
  }
};

/** The bench of `judge.mjs` with such a judge, set up with `provider` and granted as `who`. */
export async function agents(session, provider) {
  const { home, record } = session;
  const dir = join(home, "../judges");
  /** What the judges' processes wrote down, oldest first. */
  const heard = () =>
    readdirSync(join(dir, "asked"))
      .filter((name) => !name.endsWith(".go"))
      .sort()
      .map((name) => {
        const lines = readFileSync(join(dir, "asked", name), "utf8")
          .split("\n")
          .filter(Boolean);
        const [started, ...told] = lines.map((line) => JSON.parse(line));
        return { name, started, told, question: told.find(({ question }) => question) };
      });
  /** Those that were asked, in the order of their questions. */
  const asked = () =>
    heard()
      .filter(({ question }) => question)
      .sort((a, b) => a.question.at - b.question.at);
  const other = {
    settings: { provider, limits: { timeoutMs: 20_000 } },
    asked: () => asked().length,
    close() {},
  };
  const self = await bench(session, { other });
  /** Those seen to have ended. A machine with few numbers for its processes soon gives theirs to others. */
  const gone = new Set();
  const alive = (one) => {
    if (!gone.has(one.name) && !runs(one)) gone.add(one.name);
    return !gone.has(one.name);
  };
  const tmp = join(dir, "tmp");
  // Beside what the agents need, keys of Orrery's own environment, which are not for an agent that is asked.
  const env = {
    ORRERY_EXPERIMENTAL: "claude-agent-sdk,codex-app-server",
    TMPDIR: tmp,
    ANTHROPIC_API_KEY: "sk-of-the-daemon",
    other_api_key: "sk-other",
    API_KEYS: "not one",
    CLAUDE_CODE_OAUTH_TOKEN: "token-of-the-daemon",
  };
  const told = new Set();
  const signIn = (said) => writeFileSync(join(dir, "signed-in"), `${JSON.stringify(said)}\n`);
  const judges = {
    ...self,
    asked,
    signIn,
    /** Let a judge that waits give its answer. */
    release: ({ name }) => writeFileSync(join(dir, "asked", `${name}.go`), ""),
    open: (more) => self.open({ ...env, ...more }),
    /** Whether the process that the last question started, for the one after it, runs and was told something. */
    followed() {
      const last = asked()
        .filter(({ name }) => !told.has(name))
        .at(-1);
      const follows = ({ name, question, told }) => !question && name > last.question.from && told.length > 0;
      return !last || heard().some(follows);
    },
    /**
     * Until those that answered are gone, and the next ones are ready: how far they are is a matter of speed. A
     * session of Claude Code says nothing for a second while it starts, and a slow machine takes longer to start it.
     */
    async quiet() {
      const end = Date.now() + 20_000;
      const starts = () => Date.now() < end && !judges.followed();
      for (let [last, rests] = [undefined, 0]; rests < 30 || asked().some(alive) || starts(); await wait(50)) {
        const probed = readdirSync(join(dir, "probed")).length;
        const now = JSON.stringify([probed, ...heard().map(({ name, told }) => [name, told.length])]);
        rests = now === last ? rests + 1 : 0;
        last = now;
      }
    },
    /** Play, and let the agent go on only when all is quiet, unless the play is `beside` others. */
    async play(by, name, who, beside = false) {
      let over = false;
      const playing = self.play(by, name, who).finally(() => (over = true));
      playing.catch(() => {});
      while (!over) {
        await wait(20);
        if (!existsSync(join(dir, "waits"))) continue;
        if (!beside) await judges.quiet();
        unlinkSync(join(dir, "waits"));
      }
      await playing;
    },
    /** Stop, and look at what the judges were told and at what is left of them. */
    async stop() {
      await self.stop();
      for (const one of asked()) if (!told.has(one.name)) record("a judge", shown(one));
      const news = heard().filter(({ name }) => !told.has(name));
      for (const { name } of news) told.add(name);
      // How soon one is gone that a daemon tells to end as it ends itself is a matter of speed.
      for (let tries = 0; tries < 50 && news.some(alive); tries++) await wait(20);
      record("the judges' processes", {
        started: news.length,
        running: news.filter(alive).length,
        directories: readdirSync(tmp).map((name) => name.replace(/[^-]*$/, "")),
      });
    },
    issue: (name) => self.issue(name, { disclose: ["edits", "mcp-calls", "commands", "network-hosts"] }),
    /** Start with this said of the judge, look at the setup, let something be judged unless `play` is null, and stop. */
    async attempt(step, said, who, { env, play = "ready" } = {}) {
      record("an attempt", step);
      self.configure(said);
      await judges.open(env);
      await self.status(who);
      if (play) await judges.play("judged", play, who);
      await judges.stop();
    },
    /** The same with a grant for just that. */
    async granted(step, said, more) {
      self.configure(said);
      await judges.attempt(step, said, await judges.issue(step.replaceAll(" ", "-")), more);
    },
  };
  signIn({ loggedIn: true, authMethod: "claude.ai", apiProvider: "firstParty" });
  self.configure();
  await judges.open();
  await judges.stop();
  await self.budgeted();
  return judges;
}

export async function session(session) {
  const named = (agent, more = { billing: "unverified" }) => ({ provider: { kind: "acp", agent, ...more } });
  const judges = await agents(session, named("own").provider);
  const { asked, release, quiet, issue, open, status, play, stop, attempt, granted, configure } = judges;
  configure();
  const who = await issue("who");
  await open();
  await status(who);
  for (const name of ["turns", "turn-stays"]) await play("judged", name, who);
  await play("judged", "kinds", who);
  for (const by of ["shut", "many"]) await play(by, "some", who);

  // Three questions at once: two are asked, and the third goes to the person without a judge.
  const waiting = [];
  for (const before of [asked().length, asked().length + 1]) {
    waiting.push(play("judged", "turn-waits", who, true));
    while (asked().length === before) await wait(20);
  }
  const [first, second] = asked().slice(-2);
  await play("judged", "one", who, true);
  release(first);
  await waiting[0];
  release(second);
  await waiting[1];
  await quiet();
  await stop();
  await attempt("no answer in time", { limits: { timeoutMs: SILENT_MS } }, who, { play: "turn-silent" });

  await attempt("nothing said of the bill", named("own", {}), who);
  await attempt("by another than was granted", named("argued"), who);
  const wrong = {
    "another bill": named("own", { billing: "plan" }),
    "no name of a model": named("own", { billing: "unverified", model: "a b" }),
    "an unknown field": named("own", { billing: "unverified", x: 1 }),
    "a destination": { destination: "https://127.0.0.1/", credential: "judge-key" },
    ...Object.fromEntries(["nobody", "claude", "secret"].map((agent) => [`by ${agent}`, named(agent)])),
  };
  // The status says that these are invalid, and one of those has been played above.
  for (const [step, said] of Object.entries(wrong)) await attempt(step, said, who, { play: null });
  for (const agent of ["argued", "missing", "dies", "signed-out"]) await granted(`granted ${agent}`, named(agent));
  for (const agent of ["silent", "closed"])
    await granted(`granted ${agent}`, { ...named(agent), limits: { timeoutMs: SILENT_MS } });
  for (const more of [{ model: "small" }, { model: "huge" }, { effort: "high" }, { effort: "max" }])
    await granted(`set to ${Object.values(more)}`, named("own", { billing: "unverified", ...more }));
}
