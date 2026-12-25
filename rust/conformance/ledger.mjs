/**
 * The ledger: every suite that starts a daemon, and whether it passes with the Rust one.
 *
 * `ledger.toml` uses the small part of TOML that JSON shares, so that Cargo tools and people can
 * read it and this file can write it: `[[suite]]` tables of strings, whole numbers and string lists.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

export const LEDGER = fileURLToPath(new URL("ledger.toml", import.meta.url));

/** How a suite reaches its daemon. */
export const HOW = {
  process: "starts `orrery serve` as a program",
  bridge: "calls `startDaemon`; the bridge can serve it from a program instead",
  inside: "calls `startDaemon` with objects no other program can hold; its Rust tests stand for it",
  browser: "Playwright, with a daemon as a program",
  script: "a script outside Vitest",
};
/** Where a suite stands with the Rust daemon. */
export const RUST = {
  untried: "not run yet",
  stopped: "reached a `todo!`; `waits_for` says which, each with the piece it belongs to",
  failing: "ran, and not every test passed that passes on the TypeScript daemon",
  passing: "every test that passes on the TypeScript daemon passes",
};
const FIELDS = [
  "file",
  "how",
  "project",
  "command",
  "env",
  "needs",
  "node",
  "node_skipped",
  "stands",
  "rust",
  "rust_passed",
  "waits_for",
  "note",
];

/** Parse the ledger's part of TOML. Anything else is an error, with its line number. */
export function parse(text) {
  const suites = [];
  text.split("\n").forEach((raw, index) => {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) return;
    if (line === "[[suite]]") return void suites.push({});
    const pair = /^([a-z_]+) = (.+)$/.exec(line);
    const fail = (why) => {
      throw new Error(`ledger.toml:${index + 1}: ${why}`);
    };
    if (!pair || suites.length === 0) return fail(`unexpected "${line}"`);
    const [, key, value] = pair;
    if (!FIELDS.includes(key)) return fail(`unknown field "${key}"`);
    try {
      suites.at(-1)[key] = JSON.parse(value);
    } catch {
      fail(`"${key}" is not a string, a number or a list`);
    }
  });
  return suites;
}

const HEADER = `# Every suite that starts a daemon, and whether it passes with the Rust one.
# Written by \`node rust/conformance/run.mjs\`; see rust/conformance/README.md. Edit \`how\`, \`env\`,
# \`needs\`, \`stands\` and \`note\` by hand, never the results.
`;

const literal = (value) =>
  Array.isArray(value) ? `[${value.map((item) => JSON.stringify(item)).join(", ")}]` : JSON.stringify(value);

export function format(suites) {
  const sorted = [...suites].sort((a, b) => (a.file < b.file ? -1 : a.file > b.file ? 1 : 0));
  const tables = sorted.map((suite) =>
    [
      "[[suite]]",
      ...FIELDS.filter((key) => suite[key] !== undefined).map((key) => `${key} = ${literal(suite[key])}`),
    ].join("\n"),
  );
  return [HEADER, ...tables.map((table) => `${table}\n`)].join("\n");
}

export const load = () => parse(readFileSync(LEDGER, "utf8"));
export const save = (suites) => writeFileSync(LEDGER, format(suites));

/** What is wrong with one entry, in words. */
export function problems(suite) {
  const found = [];
  if (!(suite.how in HOW)) found.push(`how = "${suite.how}" is not one of ${Object.keys(HOW).join(", ")}`);
  if (suite.how === "inside" && suite.rust) found.push("an inside suite never runs with the Rust daemon: drop `rust`");
  if (suite.how !== "inside" && suite.stands) found.push("only an inside suite has `stands`");
  if (suite.how !== "inside" && !(suite.rust in RUST))
    found.push(`rust = "${suite.rust}" is not one of ${Object.keys(RUST).join(", ")}`);
  if (suite.how === "browser" && !suite.project) found.push("a browser suite names its Playwright project");
  if (suite.env?.some((setting) => !/^[A-Z_]+=/.test(setting))) found.push("env holds NAME=value settings");
  if (suite.how === "script" && !suite.command) found.push("a script suite names its command");
  return found;
}
