// How wide a saved rule may be: which title patterns and paths narrow it to something, and what is decided about
// a call that names several files, by rules of which some come from the sidecar.
import { explainPermission } from "../../../packages/agents/src/permissions.ts";
import { isWildcardPermissionRule } from "../../../packages/core/src/model/agent.ts";
import { commandLine, commandPattern, drawn, WORKSPACE } from "./rules.mjs";

const LITERALS = [
  "a",
  "Edit",
  "ok",
  " ",
  "é",
  "🚀",
  "\\.",
  "\\$",
  "\\x41",
  "\\u0041",
  "\\n",
  "\\/",
  "-",
  "]",
  "}",
  "{",
];
const SETS = ["[Gg]", "[a]", "[^a]", "[a-c]", "[ab-]", "[abc]", "[]", "[^]", "[🚀]", "[\\]\\\\]", "[\\w]", "[\\-]"];
const OTHERS = [".", "\\w", "\\D", "\\b", "\\B", "^", "$", "\\1", "\\x4", "\\u{41}", "\\cA", "\\0", "{,2}", "{a}"];
const TIMES = ["*", "+", "?", "*?", "??", "{0}", "{1}", "{2}", "{3}", "{0,}", "{2,}", "{0,3}", "{12,99}", "{3}?"];
const GROUPS = ["(", "(?:", "(?<n>", "(?=", "(?!", "(?<=", "(?<!"];

function pattern(d, depth = 0) {
  let out = d.often(0.3) ? "^" : "";
  do {
    if (depth < 3 && d.often(0.25)) out += `${d.pick(GROUPS)}${pattern(d, depth + 1)})`;
    else out += d.pick(d.often(0.55) ? LITERALS : d.often(0.5) ? SETS : OTHERS);
    if (d.often(0.25)) out += d.pick(TIMES);
    if (d.often(0.12)) out += d.often(0.3) ? "$|^" : "|";
  } while (d.often(0.6));
  return d.often(0.3) ? `${out}$` : out;
}

const title = (d) => {
  let named = 0;
  return pattern(d).replaceAll("(?<n>", (group) => (named++ === 0 ? group : "("));
};
const deep = (count, inner, end = ")") => "(".repeat(count) + inner + end.repeat(count);
const TITLES = [
  ...["", "(", "a|", "|", "^$", "^", "$", "(?i:Edit)", "(?i:e)", "x{99999999999999999999}", "^a{2}$", "^(?:)$", "^🚀$"],
  ...[deep(200, "Edit"), deep(200, "."), deep(200, "e", "){2}"), `(${deep(200, "abc", "){3}")}){0}ok`],
];

const TOPS = [
  "",
  "/",
  "//",
  "C:",
  "c:/",
  "C:\\",
  "\\\\",
  "..",
  "../",
  ".",
  "~",
  "/home",
  "/HOME",
  "/Users",
  "/root",
  "/etc",
];
const NAMES = ["", ".", "..", "h", "ho", "home", "me", "users", "root", "srv", "a.ts", "é", "K", "share"];
const path = (d) => [d.pick(TOPS), ...d.some(3, () => d.pick(NAMES))].join(d.often(0.85) ? "/" : d.pick(["", "\\"]));

const FILES = [
  ...[
    "a.md",
    "b.md",
    "docs/a.md",
    "docs/deep/b.md",
    "./docs//a.md",
    ".",
    `${WORKSPACE}/a.md`,
    `${WORKSPACE}/docs/b.md`,
  ],
  ...["/elsewhere/a.md", "/elsewhere/docs/b.md", "../a.md", "/w/repository/a.md", "C:\\work\\a.md"],
];
const WANTED = ["docs", "docs/", "", ".", "/", "/else", "/elsewhere/docs/", `${WORKSPACE}/docs`, "a", "/home", ".."];
const SHOWN = ["Move a.md to b.md", "Edit a.md", "Edit", "npm test"];

const match = (d) => ({
  ...(d.often(0.6) ? { kind: d.pick(["move", "move", "edit", "execute"]) } : {}),
  ...(d.often(0.25) ? { titlePattern: d.pick(["^Move ", "^Edit", ".", "", "("]) } : {}),
  ...(d.often(0.45) ? { path: d.pick(FILES) } : {}),
  ...(d.often(0.35) ? { pathPrefix: d.pick(WANTED) } : {}),
  ...(d.often(0.1) ? { scope: d.pick(["workspace", "outside-workspace"]) } : {}),
  ...(d.often(0.07) ? { command: commandPattern(d) } : {}),
});

/** A policy as the loader makes it, which says of each rule where it comes from. */
function policy(d) {
  const rules = d.some(6, () => ({ match: match(d), decision: d.pick(["allow", "allow", "allow", "deny", "ask"]) }));
  const origins = rules.map((_, index) => ({ layer: d.pick(["config", "sidecar", "sidecar", "default"]), index }));
  if (d.often(0.03)) origins.pop();
  return { default: d.pick(["ask", "ask", "deny", "allow"]), rules, ...(d.often(0.9) ? { origins } : {}) };
}

export default {
  title: {
    run: (titlePattern) => isWildcardPermissionRule({ match: { kind: "edit", titlePattern }, decision: "allow" }),
    cases: drawn(Number(process.env.CASES ?? 1_200), title, TITLES),
  },
  path: {
    run: (match) => isWildcardPermissionRule({ match: { kind: "edit", ...match }, decision: "allow" }),
    cases: drawn(Number(process.env.CASES ?? 500), (d) => ({
      ...(d.often(0.4) ? { path: path(d) } : {}),
      ...(d.often(0.8) ? { pathPrefix: path(d) } : {}),
    })),
  },
  files: {
    run: ({ policy, call, ctx }) => explainPermission(policy, call, ctx),
    cases: drawn(Number(process.env.CASES ?? 700), (d) => ({
      policy: policy(d),
      call: {
        title: d.pick(SHOWN),
        kind: d.pick(["move", "move", "move", "edit", "execute"]),
        locations: d.some(4, () => d.pick(FILES)),
        ...(d.often(0.1) ? { input: { command: commandLine(d) } } : {}),
        ...(d.often(0.15) ? { titleForms: [d.pick(SHOWN)] } : {}),
        ...(d.often(0.06) ? { approximate: true } : {}),
      },
      ctx: d.often(0.9) ? { workspaceCwd: WORKSPACE } : {},
    })),
  },
};
