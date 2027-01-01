/**
 * Rules in plain words made up at random, between other rules, in the configuration and in the file of standing
 * grants: which calls the judge is asked about, what it is shown, and what its answers do for an agent whose starter
 * may have some kinds of call shown and others not. `JUDGE_SEED=<n>` makes up others, `JUDGE_RUNS=<n>` more.
 */
import { rmSync, writeFileSync } from "node:fs";
import { VERDICTS } from "../judge.mjs";
import { seeded } from "../random.mjs";
import { bench, prepare as judging } from "./judge.mjs";
import { at, command, gemini, rule } from "./permissions.mjs";

export const about = "rules in plain words among others, and calls that a judge is asked about, made up at random";

const [SEED, COUNT] = [Number(process.env.JUDGE_SEED ?? 1), Number(process.env.JUDGE_RUNS ?? 16)];
const AGENTS = ["a", "b", "c", "d", "e"];
const ANSWERS = [...Object.keys(VERDICTS), "thinking", "refused", "short", "status-500", "zipped", "not-json", "gone"];
/** What a file is called, so that the judge says that of it. Most of them it is asked about. */
const names = ({ chance, pick }) =>
  `play-${chance(0.6) ? pick(["covered", "covered", "not", "unsure", "mixed", "excluded"]) : pick(ANSWERS)}.md`;

const KINDS = ["read", "read", "read", "search", "edit", "edit", "execute", "fetch", "other", "delete", "think"];
const CRITERIA = [
  "Reading notes, never keys.",
  "What is “judged” — 😀.",
  "  Running tests.  ",
  "a\nb",
  "é".repeat(700),
];
const HOSTS = [["registry.npmjs.org"], ["REGISTRY.npmjs.org", "127.0.0.1"], ["example.com"]];

/** What a rule is about. */
const match = ({ chance, pick, ...random }, workspace) => ({
  ...(chance(0.75) && { kind: pick(KINDS) }),
  ...(chance(0.15) && { path: `${pick(["", "", "./", `${workspace}/`])}judged/${names({ chance, pick, ...random })}` }),
  ...(chance(0.15) && { pathPrefix: pick(["judged/", "judged", "judged/play-c", `${workspace}/judged`, "links", ""]) }),
  ...(chance(0.25) && { scope: pick(["workspace", "workspace", "outside-workspace"]) }),
  ...(chance(0.15) && { titlePattern: pick(["^echo", "play-covered", "^Read ", "not", "^npm test$", "("]) }),
});

/** A rule for the judge that is about little, or about another kind of thing. */
function judged(random, workspace) {
  const { chance, pick } = random;
  const judge = { criterion: pick(CRITERIA) };
  if (chance(0.2)) return { match: {}, judge, advice: pick(["outsidePaths", "outsidePaths", "plans", "elicitations"]) };
  if (chance(0.15)) return { match: pick([{}, { kind: "other" }]), judge, mcp: { server: "notes", tool: "search" } };
  if (chance(0.15)) return { match: pick([{}, { kind: "fetch" }]), judge, network: pick([{}, { hosts: pick(HOSTS) }]) };
  return { match: match(random, workspace), judge };
}

/** Most agents have rules for the judge about all they read, change or run, before or after others. */
function rules(random, workspace) {
  const { chance, pick, some, upTo } = random;
  const broad = some(["read", "edit", "execute", "search"], 0.8).map((kind) => ({
    match: { kind, ...(chance(0.3) && { scope: "workspace" }) },
    judge: { criterion: pick(CRITERIA) },
  }));
  const others = Array.from({ length: upTo(4) }, () => {
    if (chance(0.5)) return judged(random, workspace);
    if (chance(0.3))
      return rule({ kind: "execute", command: pick(["echo play-not", "npm *", "rm"]) }, pick(["deny", "ask"]));
    // A plain rule about everything would leave the judge nothing.
    const about = { path: `judged/${names(random)}`, ...match(random, workspace) };
    return rule(chance(0.9) ? about : match(random, workspace), pick(["deny", "ask"]));
  });
  return chance(0.5) ? [...broad, ...others] : [...others, ...broad];
}

/** What an agent does, some of it more than once. */
function acts(random, inside) {
  const { chance, pick, upTo } = random;
  const place = () =>
    chance(0.85)
      ? inside(`judged/${names(random)}`)
      : pick(["/etc/hostname", inside("notes/plain.md"), inside("judged")]);
  const one = () => {
    if (chance(0.45)) return { read: place(), ...(chance(0.1) && { line: 1, limit: 1 }) };
    if (chance(0.35)) return { write: place(), content: "Written.\n" };
    const words = pick([`echo ${names(random)}`, "npm test", "echo a && rm x", `cat judged/${names(random)}`]);
    if (chance(0.5)) return { ask: command(words, chance(0.3) ? { rawInput: { command: words } } : {}) };
    const kind = pick(KINDS);
    return {
      ask: pick([
        { kind, title: `${kind} it`, ...at(...Array.from({ length: upTo(2) }, place)) },
        { kind: "fetch", title: "Fetch https://registry.npmjs.org/play-covered" },
        { kind: "other", title: "notes: search", rawInput: { query: names(random) } },
        { kind: "other", title: "search", ...gemini({ server_name: "notes", tool_name: "search" }) },
      ]),
    };
  };
  const pool = Array.from({ length: 7 }, one);
  return Array.from({ length: 5 + upTo(6) }, () => pick(pool));
}

export function prepare(workspace, home) {
  const random = seeded(SEED);
  const policy = () => ({ default: random.pick(["ask", "ask", "ask", "deny"]), rules: rules(random, workspace) });
  const plays = (inside) =>
    Object.fromEntries(Array.from({ length: COUNT }, (_, n) => [`made-${n}`, acts(random, inside)]));
  judging(workspace, home, plays, Object.fromEntries(AGENTS.map((id) => [id, { permissions: policy() }])), ANSWERS);
}

/** The file of standing grants, with rules for the judge as the app writes them. */
function grants(random, workspace) {
  const { chance, pick, upTo } = random;
  const later = "2099-01-01T00:00:00.000Z";
  // A path or a pattern that such a rule may not have makes the whole file unreadable: seldom.
  const read = ({ path, pathPrefix, titlePattern, ...about }) => ({
    ...about,
    ...(path && { path: chance(0.9) ? path.replace(`${workspace}/`, "") : path }),
    ...(pathPrefix && { pathPrefix: "judged/" }),
    ...(titlePattern && { titlePattern: chance(0.9) ? "play-" : titlePattern }),
    kind: pick(["read", "read", "read", "search"]),
  });
  const one = () => ({
    ...(chance(0.6)
      ? { match: read(match(random, workspace)), judge: { criterion: pick(CRITERIA) } }
      : rule(match(random, workspace), pick(["allow", "deny", "ask"]))),
    ...(chance(0.2) && { expiresAt: later }),
  });
  const some = () => ({ rules: Array.from({ length: upTo(3) }, one) });
  return { version: 4, agents: Object.fromEntries(AGENTS.filter(() => chance(0.6)).map((id) => [id, some()])) };
}

export async function session(session) {
  const random = seeded(SEED + 0x5eed);
  const { chance, pick, some } = random;
  const says = ({ options }) => ({ optionId: pick(options).id });
  const { judge, settings, inside, configure, issue, open, status, play, stop, budgeted } = await bench(session, {
    says,
  });
  const kinds = ["edits", "mcpCalls", "commands", "networkHosts", "outsidePaths"];
  const shown = ["edits", "mcp-calls", "commands", "network-hosts", "outside-paths"];
  try {
    configure();
    await open();
    await stop();
    await budgeted();
    for (let n = 0, played = 0; played < COUNT; n++) {
      // Each time a judge of one kind or the other, for some kinds of call, now and then with few calls left.
      const chat = chance(0.3) && {
        destination: judge.at("/v1/chat/completions"),
        provider: { kind: "openai-compatible", model: "m" },
      };
      const experimental = { kinds: Object.fromEntries(kinds.map((kind) => [kind, chance(0.9)])) };
      const limits = { ...settings.limits, ...(chance(0.15) && { maxCallsPerDay: 1 + 10 * n }) };
      configure({ ...chat, limits, plainRules: { ...(chance(0.9) && { experimental }), enabled: chance(0.95) } });
      const who = [undefined, await issue(`some-${n}`, { disclose: some(shown, 0.85), keyless: chance(0.1) })];
      await open();
      await status(who[1]);
      for (let left = 4; left > 0 && played < COUNT; left--) {
        if (chance(0.4)) writeFileSync(inside("orrery.permissions.json"), JSON.stringify(grants(random, inside(""))));
        else if (chance(0.3)) rmSync(inside("orrery.permissions.json"), { force: true });
        await play(pick(AGENTS), `made-${played++}`, chance(0.95) ? who[1] : who[0]);
      }
      await stop();
    }
  } finally {
    judge.close();
  }
}
