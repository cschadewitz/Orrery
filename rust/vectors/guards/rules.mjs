/** Made-up permission rules, commands and calls. Their vocabularies are small, so that rules and calls often meet. */

/** What is drawn with a recorder's `random`. */
export function dice(random) {
  const upTo = (n) => Math.floor(random() * n);
  return {
    pick: (list) => list[upTo(list.length)],
    often: (chance) => random() < chance,
    some: (most, make) => Array.from({ length: upTo(most + 1) }, () => make()),
  };
}

/** A group's cases: `first`, then `count` made up ones. */
export function drawn(count, make, first = []) {
  return function* cases({ random }) {
    const d = dice(random);
    for (const input of first) yield { input };
    for (let i = 0; i < count; i++) yield { input: make(d) };
  };
}

export const WORKSPACE = "/w/repo";
export const KINDS = ["read", "edit", "delete", "move", "search", "execute", "think", "fetch", "switch_mode", "other"];

const PROGRAMS = [
  "git",
  "npm",
  "rm",
  "ls",
  "echo",
  "node",
  "/usr/bin/git",
  "./run.sh",
  "GIT",
  "git.exe",
  "C:\\bin\\npm.cmd",
];
const WORDS = [
  "push",
  "status",
  "run",
  "build",
  "test",
  "publish",
  "-C",
  "repo",
  "origin",
  "-rf",
  "x",
  "--force",
  "commit",
  "-m",
];
const QUOTED = [
  "'a b'",
  '"a && b"',
  '"$HOME"',
  "'$HOME'",
  '"a\\"b"',
  "a\\ b",
  "''",
  '""',
  "'it'\\''s'",
  "*",
  "'*'",
  "$X",
  "~",
  "é",
  "a*b",
  "?",
  "[ab]",
  "{a,b}",
];
const WRAPPED = [
  "sudo",
  "env",
  "bash -c",
  "sh -lc",
  "xargs",
  "command",
  "nohup",
  "time",
  "exec",
  "eval",
  "CI=1",
  "A=b C=d",
  "sudo -u root",
];
const JOINED = [" && ", " || ", "; ", " | ", " & ", "\n", ";", "&&", " |& "];
const TAILS = [
  " > out.txt",
  " 2>&1",
  " < in",
  " >> log",
  " &> f",
  " 2>/dev/null",
  " <<EOF",
  " $(id)",
  " `id`",
  " <(a)",
  " # note",
  " \\\n  x",
  ")",
  " 'open",
  ' "open',
];

/** One simple command, as an agent might write it. */
function simple(d) {
  const words = [d.often(0.15) ? d.pick(WRAPPED) : "", d.pick(PROGRAMS)];
  for (const word of d.some(3, () => (d.often(0.2) ? d.pick(QUOTED) : d.pick(WORDS)))) words.push(word);
  let text = words.filter((word) => word !== "").join(d.often(0.05) ? "  " : " ");
  if (d.often(0.05)) text = `${text.split(" ")[0]} '${text}'`;
  return d.often(0.12) ? text + d.pick(TAILS) : text;
}

/** A command line of one to three commands. */
export function commandLine(d) {
  let text = simple(d);
  for (const more of d.some(2, () => simple(d))) if (d.often(0.5)) text += d.pick(JOINED) + more;
  if (d.often(0.04)) text = `(${text})`;
  if (d.often(0.04)) text = `bash -lc '${text}'`;
  return text;
}

/** A rule's `command`, mostly one that is a pattern. */
export function commandPattern(d) {
  const words = [d.pick(["git", "npm", "rm", "ls", "echo"]), ...d.some(2, () => d.pick(WORDS))];
  if (d.often(0.4)) words.push("*");
  return d.often(0.06)
    ? d.pick(["*", "", "git * push", "a && b", "$X *", "npm > f", "'*'", "'git push' *"])
    : words.join(" ");
}

export const PATHS = [
  "src/a.ts",
  "src/b.ts",
  "src",
  ".",
  "docs/x.md",
  `${WORKSPACE}/src/a.ts`,
  `${WORKSPACE}/src/deep/c.ts`,
  WORKSPACE,
  `${WORKSPACE}/`,
  "/w/repository/a.ts",
  "/etc/hosts",
  "../other/a.ts",
  `${WORKSPACE}/../secret`,
  "src/../src/a.ts",
  "./src//a.ts",
  "~/notes",
  "/tmp/x/a.ts",
  "C:\\work\\a.ts",
  "src/01ARZ3NDEKTSV4RRFFQ69G5FAV/a.ts",
  "src/é.ts",
];
const PREFIXES = ["src", "src/", "docs/", "/etc/", `${WORKSPACE}/src`, "", "s"];
const TITLES = [
  "Read src/a.ts",
  "Edit src/a.ts",
  "npm test",
  "git push",
  "github: create_issue",
  "create_issue(title: x)",
  "Run command",
  "",
  "Fetch https://a.example/",
  'grep "x"',
  "Read src/a.ts (3 - 7)",
];
const PATTERNS = [
  "^Read ",
  "^git push",
  "^npm ",
  "create_issue",
  "^github: create_issue$",
  "^$",
  "a\\.ts",
  ".",
  "(",
  "^Run command$",
  "\\bpush\\b",
];

const decision = (d) => d.pick(["allow", "deny", "ask"]);

/** A rule's `match`. */
export function ruleMatch(d) {
  const match = {};
  if (d.often(0.75)) match.kind = d.pick(d.often(0.6) ? ["read", "edit", "execute", "other"] : KINDS);
  if (d.often(0.25)) match.titlePattern = d.pick(PATTERNS);
  if (d.often(0.2)) match.path = d.pick(PATHS);
  if (d.often(0.15)) match.pathPrefix = d.pick(PREFIXES);
  if (d.often(0.2)) match.scope = d.pick(["workspace", "outside-workspace"]);
  if (d.often(match.kind === "execute" ? 0.6 : 0.08)) match.command = commandPattern(d);
  return match;
}

export const rule = (d) => ({ match: ruleMatch(d), decision: decision(d) });

/** An evaluated policy. */
export function policy(d) {
  return {
    default: decision(d),
    rules: d.some(5, () => rule(d)),
    ...(d.often(0.05) ? { commandsRestricted: true } : {}),
  };
}

const RAW = [
  undefined,
  null,
  "npm test",
  { command: null },
  { command: "" },
  { command: 7 },
  { command: [] },
  { command: ["git", 1] },
  { path: "a.ts" },
  {},
];
const META = [
  { "gemini-cli": { mcp: { server_name: "github", tool_name: "create_issue" } } },
  { "gemini-cli": { mcp: { server_name: "git: hub", tool_name: "x" } } },
  { "gemini-cli": { mcp: null } },
  { "gemini-cli": {} },
  {},
  null,
];

/** A tool call as an agent sends it over ACP, without its id. */
export function toolCall(d) {
  const call = {};
  if (d.often(0.9)) call.kind = d.pick(d.often(0.7) ? ["read", "edit", "execute", "other"] : KINDS);
  const command = commandLine(d);
  const execute = call.kind === "execute" || d.often(0.08);
  if (d.often(0.95))
    call.title = execute && d.often(0.6) ? (d.often(0.1) ? `\`${command}\`` : command) : d.pick(TITLES);
  if (execute && d.often(0.6)) {
    call.rawInput = { command: d.often(0.25) ? d.pick([["bash", "-lc", command], command.split(" ")]) : command };
  } else if (d.often(0.15)) {
    const raw = d.pick(RAW);
    if (raw !== undefined) call.rawInput = raw;
  }
  if (d.often(0.6)) call.locations = d.some(3, () => ({ path: d.pick(PATHS) }));
  if (d.often(0.12)) call._meta = d.pick(META);
  return call;
}
