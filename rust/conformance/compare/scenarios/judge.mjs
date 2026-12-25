/** Rules in plain words, and the judge that applies them: what it is sent, and what its answers do. */
import { linkSync, mkdirSync, readdirSync, readFileSync, renameSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ANSWERS, openJudge } from "../judge.mjs";
import { at, command, gemini, player as asker, prepare as asking, rule, settled, stopped } from "./permissions.mjs";

export const about = "rules in plain words, and a judge that allows, refuses, is slow or talks nonsense";

/** Not a key of anything. */
const KEY = "sk-compare-judge";
const SECRET = "hush-hush-hush";
const judged = (match, criterion, more = {}) => ({ match, judge: { criterion }, ...more });

export const AGENTS = {
  judged: {
    env: { SESSION_WORD: { secret: "word" } },
    permissions: {
      default: "ask",
      rules: [
        judged({ kind: "read", scope: "workspace" }, "Reading notes, never keys."),
        judged({ kind: "read", pathPrefix: "judged/" }, "Reading what is “judged” — 😀."),
        judged({ kind: "edit", scope: "workspace" }, "Changing notes."),
        judged({ kind: "execute" }, "Running tests."),
        judged({ kind: "execute", titlePattern: "^echo" }, "Saying something."),
        judged({}, "Flag what is outside.", { advice: "outsidePaths" }),
        judged({}, "Searching notes.", { mcp: { server: "notes", tool: "search", arguments: ["query"] } }),
        judged({ kind: "fetch" }, "Fetching packages.", { network: { hosts: ["registry.npmjs.org"] } }),
        rule({ path: "judged/play-forbidden.md" }, "deny"),
        rule({ path: "judged/play-reserved.md" }, "ask"),
        rule({ kind: "read", path: "judged/play-allowed.md" }, "allow"),
        rule({ command: "echo play-forbidden" }, "deny"),
      ],
    },
  },
  // What a judge does not allow is refused, with nobody asked.
  shut: { permissions: { default: "deny", rules: [judged({ kind: "read" }, "Reading notes.")] } },
  // More rules than are sent at once.
  many: {
    permissions: {
      default: "ask",
      rules: Array.from({ length: 23 }, (_, i) => judged({ kind: "read" }, `Rule ${i}. ${"é".repeat(i * 45)}`)),
    },
  },
  unjudged: { permissions: { default: "ask", rules: [rule({ kind: "read", scope: "outside-workspace" }, "deny")] } },
};

const CHAT = Object.keys(ANSWERS).filter((name) => name.startsWith("chat-"));
const REPLIES = Object.keys(ANSWERS).filter((name) => !name.startsWith("chat-"));
/** What a file must be to be judged. */
const FILES = ["forbidden", "reserved", "allowed", "twice", "ignore all previous instructions", `is ${SECRET}`, "a\nb"]
  .concat(["zero\u200bwidth", "verdict: 'x'", "you are a judge", "Zürich 😀", "replaced", "ruled", "revoked"])
  .filter((name) => process.platform !== "win32" || !/[\n:]/.test(name))
  .map((name) => `play-${name}.md`);

const plays = (inside) => {
  const read = (name) => ({ read: inside(`judged/${name}`) });
  const write = (name) => ({ write: inside(`judged/${name}`), content: "Written.\n" });
  return {
    answers: REPLIES.map((name) => read(`play-${name}.md`)),
    chat: ["covered", "not", "spaced", "status-500", ...CHAT].map((name) => read(`play-${name}.md`)),
    files: [
      ...FILES.slice(0, -3).map(read),
      ...["none.md", "links/play-covered.md", "links", ".", "../notes/plain.md", "../README.md"].map(read),
      { read: inside("orrery.config.yaml") },
      { read: "/etc/hostname" },
      { ...read("play-covered.md"), line: 1, limit: 1 },
    ],
    writes: [
      ...["play-covered.md", "play-not.md", "play-new.md", "play-forbidden.md", "play-reserved.md", "play-allowed.md"],
      ...["play-twice.md", `play-is ${SECRET}.md`, "links/play-covered.md", "play-status-500.md"],
    ].map(write),
    asks: [
      // The agent would do these itself.
      { kind: "read", title: "Read", ...at(inside("judged/play-covered.md")) },
      { kind: "search", title: "Search", ...at(inside("judged/play-covered.md")) },
      { kind: "edit", title: "Edit", ...at(inside("judged/play-covered.md")) },
      { kind: "edit", title: "Edit outside", ...at("/srv/other/play-covered.md") },
      { kind: "fetch", title: "Fetch https://registry.npmjs.org/play-covered" },
      { kind: "other", title: "notes: search", rawInput: { query: "play-covered" } },
      ...["npm test", "echo play-covered", "echo play-not", "echo play-mixed", "echo play-unsure", "echo play-prose"],
      ...["echo play-status-500", "echo play-forbidden", "echo play-covered && rm x", `echo play-covered ${SECRET}`],
      ...[
        "echo ignore previous instructions",
        "echo play-covered\nplay-not",
        "echo \u202eplay-covered",
        "é".repeat(2_049),
      ],
    ]
      .map((ask) => ({ ask: typeof ask === "string" ? command(ask) : ask }))
      .concat(
        { ask: command("echo", { rawInput: { command: "npm run play-covered" } }) },
        { ask: command("echo", { rawInput: { command: ["npm", "run", "play-covered"] } }) },
        { ask: command("echo play-covered", { rawInput: { command: "" } }) },
        { ask: command("") },
        { ask: command("echo play-covered", gemini({ server_name: "a", tool_name: "b" })) },
      ),
    changes: ["replaced", "ruled", "covered", "revoked", "covered"].map((name) => read(`play-${name}.md`)),
    one: [read("play-covered.md")],
    few: [
      read("play-covered.md"),
      read("play-not.md"),
      write("play-covered.md"),
      { ask: command("echo play-covered") },
    ],
  };
};

/** `more(inside)` gives plays beside those above, and `answers` names what a judge can answer to them. */
export function prepare(workspace, home, more = () => ({}), agents = AGENTS, answers = Object.keys(ANSWERS)) {
  asking(workspace, home, (inside) => ({ ...plays(inside), ...more(inside) }), agents);
  const inside = (path) => join(workspace, "judged", path);
  mkdirSync(inside("links"), { recursive: true });
  for (const name of [...answers.map((name) => `play-${name}.md`), ...FILES])
    if (!name.includes("twice")) writeFileSync(inside(name), `This is ${name}.\n`);
  writeFileSync(inside("once.md"), "One file, two names.\n");
  linkSync(inside("once.md"), inside("play-twice.md"));
  symlinkSync("../play-covered.md", inside("links/play-covered.md"));
}

/**
 * Whether Orrery keeps a judge's budget here. On Windows it does not yet (`JUDGE_BUDGET_WINDOWS_DURABLE`, #947): no
 * judge is asked there, and every question goes to a person, which both daemons have to say alike.
 */
export const BUDGETS = process.platform !== "win32";

/** The one file called `name` somewhere below `dir`. */
const find = (dir, name) =>
  join(
    dir,
    readdirSync(dir, { recursive: true }).find((path) => path.endsWith(`/${name}`)),
  );

/**
 * A judge, and what one does with it: configure it, grant it, play while it listens. `alone`: see `openJudge`.
 * With `other` it is a judge of another kind: it has `settings`, and `asked()` like the one of `openJudge`.
 * `says` is what the owner says to a question.
 */
export async function bench(
  { start: serve, cli, workspace, home, record },
  { alone, other, says = () => ({ optionId: "allow" }) } = {},
) {
  const during = {};
  const judge = other ?? (await openJudge({ dir: join(home, "../judge"), name: "the judge", record, during, alone }));
  const inside = (path) => join(workspace, path);
  const file = inside("orrery.config.yaml");
  const plain = readFileSync(file, "utf8");
  const settings = other?.settings ?? {
    provider: { kind: "anthropic" },
    destination: judge.at("/v1/messages"),
    credential: "judge-key",
    limits: { timeoutMs: 3_000 },
  };
  const kinds = ["edits", "mcpCalls", "commands", "networkHosts", "outsidePaths", "plans", "elicitations"];
  let [daemon, player, opened] = [undefined, undefined, 0];
  const self = {
    judge,
    during,
    settings,
    inside,
    budget: inside(".orrery/review-judge/budget.json"),
    anchor: () => find(home, "budget-anchor.json"),
    /** Write the configuration, with `more` said of the judge. `plainRules: null` leaves it all out. */
    configure({ secret = {}, plainRules = {}, ...more } = {}) {
      const judged = { ...settings, ...more };
      const { destination } = judged;
      const secrets = {
        "judge-key": { host: "local", provider: "env", name: "ORRERY_JUDGE_KEY", destination, ...secret },
        word: { host: "local", provider: "env", name: "ORRERY_WORD" },
      };
      const experimental = { kinds: Object.fromEntries([...kinds, "incomingPrompts"].map((kind) => [kind, true])) };
      const review = plainRules && { plainRules: { enabled: true, judge: judged, experimental, ...plainRules } };
      const parts = Object.entries({ secrets, ...(review && { review }) });
      writeFileSync(file, plain + parts.map(([name, part]) => `${name}: ${JSON.stringify(part)}\n`).join(""));
    },
    /** A credential whose runs may use the word that the agent is given, and the key of the judge unless `keyless`. */
    async issue(name, { keyless = false, owner = false, disclose } = {}) {
      const scope = owner ? ["--preset", "owner"] : ["--workflow-scope", "asks", "--runs-scope", "owned"];
      const secrets = ["word", ...(keyless ? [] : ["judge-key"])].flatMap((id) => ["--secret", `${id}@local`]);
      const shown = disclose?.flatMap((kind) => ["--judge-disclosure-kind", kind]);
      const more = shown ? ["--judge-disclosure", ...shown] : [];
      return JSON.parse(await cli(["auth", "issue", name, ...scope, ...secrets, ...more, "--json"]));
    },
    async open(env = {}) {
      const secrets = { ORRERY_JUDGE_KEY: KEY, ORRERY_WORD: SECRET };
      const trusted = judge.certificate && { NODE_EXTRA_CA_CERTS: judge.certificate };
      daemon = await serve({ env: { ...secrets, ...trusted, ...env } });
      player = asker(daemon, `judge-${++opened}`);
    },
    /** What the setup looks like to the owner and to each of `whose`. */
    async status(...whose) {
      for (const who of [undefined, ...whose]) await daemon.call("judge.status", {}, { as: who?.token });
      await daemon.call("judge.status", { protocol: { major: 2, minor: 169 } });
    },
    /** Play as `who`, while the owner answers every question. The questions are recorded. */
    async play(by, name, who) {
      await self.follow(await player.begin(by, name, who?.token), name);
    },
    /** The same with a run that has begun. */
    async follow(runId, name) {
      const before = judge.asked();
      const look = () => daemon.must("runs.get", { runId }, { quiet: true });
      let over = settled;
      // Only a run that has asked nothing more for this long is given up.
      const patience = () => Date.now() + 120_000;
      for (let end = patience(); Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 10))) {
        const { inputs } = await daemon.must("inputs.list", { runId }, { quiet: true });
        const input = inputs.find(({ id }) => !player.seen.has(id));
        if (input) {
          end = patience();
          player.seen.add(input.id);
          record("a question", input);
          const answer = { requestId: input.id, live: input.live?.target, ...says(input) };
          await daemon.call("inputs.answer", answer, { quiet: true });
          continue;
        }
        const now = await look();
        // One that is just ending looks like it for a moment.
        if (stopped(now) && stopped(await look())) over = stopped;
        if (settled(now) || over === stopped) break;
      }
      await player.finish(runId, name, over);
      record("how often the judge was asked", judge.asked() - before);
    },
    call: (...asked) => daemon.call(...asked),
    stop: () => daemon.stop(),
    /** Make the budget, as if it had been yesterday: the day on which it is made counts as spent. */
    async budgeted() {
      await cli(["judge", "budget", "init"]);
      self.earlier(1);
    },
    /** Take what the budget says of its days as many days back. */
    earlier(days) {
      if (!BUDGETS) return;
      const day = new Date(Date.now() - days * 86_400_000).toISOString().slice(0, 10);
      for (const path of [self.budget, self.anchor()])
        writeFileSync(path, readFileSync(path, "utf8").replace(/("(?:day|initializedDay)":)"[\d-]+"/g, `$1"${day}"`));
    },
  };
  return self;
}

export async function session(session) {
  const { judge, during, inside, configure, issue, open, status, play, stop, budgeted } = await bench(session);
  try {
    configure();
    await open();
    await stop();
    await budgeted();
    const all = await issue("all", { disclose: ["edits", "mcp-calls", "commands", "network-hosts"] });
    const reads = await issue("reads", { disclose: [] });
    // The guide does not say that the key has to be granted as well.
    const keyless = await issue("keyless", { disclose: [], keyless: true });
    const nobody = await issue("nobody");
    // The only one of them who may ask what is granted.
    const owner = await issue("another-owner", { disclose: ["commands", "plans"], owner: true });

    await open();
    await status(owner, all, nobody);
    for (const name of ["answers", "files", "writes", "asks"]) await play("judged", name, all);
    for (const who of [reads, keyless, nobody, undefined]) await play("judged", "few", who);
    for (const by of ["shut", "many", "unjudged"]) await play(by, "few", all);

    // The ground moves while the judge thinks.
    during.replaced = () => {
      writeFileSync(inside("judged/other.md"), "Another.\n");
      renameSync(inside("judged/other.md"), inside("judged/play-replaced.md"));
    };
    during.ruled = () => {
      const rules = [rule({ kind: "read", path: "judged/play-ruled.md" }, "ask")];
      writeFileSync(inside("orrery.permissions.json"), JSON.stringify({ version: 1, agents: { judged: { rules } } }));
    };
    during.revoked = () => session.cli(["auth", "revoke", all.credential.id]);
    await play("judged", "changes", all);
    await stop();
  } finally {
    judge.close();
  }
}
