// How a shell command and a command pattern are taken apart, and which commands a pattern catches.
import {
  broaderCommandPatterns,
  commandCatches,
  commandTextOf,
  mcpToolClaimOf,
  neutralPart,
  parseCommand,
  parseCommandPattern,
  programName,
  quoteWord,
} from "../../../packages/core/src/model/command-words.ts";
import { commandLine, commandPattern, drawn, toolCall } from "./rules.mjs";

const LINES = [
  "",
  " ",
  "\t",
  "git",
  "git\u00a0push",
  "git\u2003push",
  "'",
  '"',
  "\\",
  "a\\",
  "a\\\nb",
  "$'x'",
  '$"x"',
  "a#b",
  "# only a comment",
  "a;;b",
  "a&&&b",
  "!x",
  "! git push",
  "if true; then git push; fi",
  "for x in a b; do rm $x; done",
  "{ git push; }",
  "[[ -f x ]] && git push",
  "f() { git push; }",
  "git push\r\nls",
  "3>&1 git push",
  "git push >&2",
  "git push 2>&-",
  "2 > x",
  "cd dir && git push",
  "cd a b",
  "\ud83d\ude00 git push",
  'bash -lc "git push"',
  "bash -lc 'bash -c \"git push\"'",
];

const WORDS = [
  ...[
    "",
    "git",
    "/usr/bin/git",
    "C:\\bin\\git.exe",
    "GIT.EXE",
    "npm.cmd",
    "a b",
    "it's",
    "$x",
    "*",
    "a/b/",
    "é",
    "x.ps1",
    ".",
  ],
  ...["a\nb", "~", "-x", "a=b", "\\", '"', "a,b", "%x%", "a:b", "@x", "+x", "\u0130.exe", "a\u2028b"],
];

export default {
  parse: { run: (text) => parseCommand(text), cases: drawn(900, commandLine, LINES) },
  pattern: { run: (text) => parseCommandPattern(text) ?? null, cases: drawn(150, commandPattern, LINES) },
  broader: { run: (text) => broaderCommandPatterns(text), cases: drawn(300, commandLine, LINES) },
  /** Whether a rule's words catch each part of a command, and whether the part is neutral. */
  catches: {
    run: ({ pattern, text }) => {
      const parsed = parseCommandPattern(pattern);
      return parseCommand(text).parts.map((part) => [parsed ? commandCatches(parsed, part) : null, neutralPart(part)]);
    },
    cases: drawn(900, (d) => {
      const text = commandLine(d);
      const own = text.split(/\s+/).filter((word) => /^[\w./-]+$/.test(word) && d.often(0.6));
      return { pattern: d.often(0.6) && own.length > 0 ? own.join(" ") : commandPattern(d), text };
    }),
  },
  /** The command and the MCP tool that a tool call carries. */
  call: {
    run: (call) => ({ command: commandTextOf(call) ?? null, claim: mcpToolClaimOf(call) ?? null }),
    cases: drawn(500, toolCall),
  },
  word: { run: (word) => ({ program: programName(word), quoted: quoteWord(word) }), cases: drawn(0, undefined, WORDS) },
};
