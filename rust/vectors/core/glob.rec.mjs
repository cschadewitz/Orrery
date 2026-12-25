// What `expandPatterns` finds in a directory with the files and links of the `tree` group. The answer
// names what it found with the directory cut off, and `$DIR` in a pattern is the directory.
// Record it with Node 24.22 or later: `**/../**` went into links before.
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, posix, win32 } from "node:path";
import { expandPatterns } from "@orrery/core";

const TREE = [
  "a.yaml",
  "b.yml",
  ".hidden.yaml",
  "README.md",
  "x{y}.yaml",
  "[z].yaml",
  "a+b (1).yaml",
  "workflows/a.yaml",
  "workflows/b.yaml",
  "workflows/a1.yaml",
  "workflows/a10.yaml",
  "workflows/.draft/c.yaml",
  "workflows/nested/deep.yaml",
  "workflows/nested/deeper/a.yaml",
  "templates/sdlc/review.md",
  "templates/strict/sdlc/review.md",
  "templates/été.md",
  "templates/\u{1f600}.md",
];
const LINKS = [
  ["linked", "workflows"],
  ["workflows/self", "../workflows"],
  ["link.yaml", "a.yaml"],
  ["dangling.yaml", "nowhere"],
];

const expand = async (patterns) => {
  // One deeper than the temporary directory, so that a pattern with `..` finds nothing of other programs.
  const outside = mkdtempSync(join(tmpdir(), "orrery-glob-"));
  const dir = join(outside, "in");
  try {
    for (const file of TREE) {
      mkdirSync(join(dir, dirname(file)), { recursive: true });
      writeFileSync(join(dir, file), "");
    }
    for (const [link, target] of LINKS) symlinkSync(target, join(dir, link));
    const found = await expandPatterns(
      patterns.map((pattern) => pattern.replace("$DIR", dir)),
      dir,
    );
    return found.map((path) => (path === dir ? "$DIR" : path.replace(`${dir}/`, "")));
  } finally {
    rmSync(outside, { recursive: true, force: true });
  }
};

const written = [
  ["one.yaml"],
  ["$DIR/one.yaml", "one.yaml"],
  ["workflows/**/*.{yaml,yml}"],
  ["$DIR/workflows/**/*.yaml"],
  ["templates/**/*.md", "templates/*.md"],
  ["**"],
  ["./**"],
  ["**/"],
  ["*/"],
  ["*"],
  [".*"],
  ["**/.*/**"],
  ["workflows\\*.yaml"],
  ["./workflows/./*.yaml"],
  ["workflows/../*.yaml"],
  ["workflows/nested/**/../*.yaml"],
  ["workflows/**/../**/a.yaml"],
  ["**/nested/.."],
  ["linked/*.yaml"],
  ["linked/**/*.yaml"],
  ["linked/**"],
  ["workflows/a{1..10}.yaml"],
  ["workflows/a{01..10}.yaml"],
  ["workflows/{a..c}.yaml"],
  ["workflows/{a,b}{,1}.yaml"],
  ["{a,b}.{yaml,yml}"],
  ["x{y}.yaml"],
  ["x{{y}}*.yaml"],
  ["{x{y},a}.yaml"],
  ["[[]z].yaml"],
  ["[ab].yaml"],
  ["[!a].y*ml"],
  ["workflows/[[:alpha:]].yaml"],
  ["workflows/a[[:digit:]].yaml"],
  ["workflows/[a-b]*.yaml"],
  ["workflows/[b-a].yaml"],
  ["workflows/[a.yaml"],
  ["templates/?t?.md"],
  ["workflows/?.yaml"],
  ["workflows/a?.yaml"],
  ["workflows/@(a|b).yaml*"],
  ["workflows/!(a).yaml*"],
  ["workflows/!(a|b)*"],
  ["workflows/+(a|1|0).yaml?(x)"],
  ["workflows/*(a|1)?(0).y*"],
  ["{!(a),b}.y?(a)ml"],
  ["+(a|+b (1)).yaml*"],
  ["*.yaml", "a.yaml", "**/a.yaml"],
  ["../*/a.yaml{,x}/../../*.md"],
  ["$DIR/*/nested/*.yaml"],
];

/** Where a pattern with characters outside the BMP is read by halves, and what Node finds from that. */
const astral = [
  ["\u{1f600}.txt", "[\u{1f600}].txt"],
  ["\u{1f600}.txt", "[\u{1f600}][\u{1f600}].txt"],
  ["\u{1f600}.txt", "[!\u{1f600}].txt"],
  ["\u{1f600}.txt", "[!a][!a].txt"],
  ["\u{1f600}.txt", "[a-\u{1f600}].txt"],
  ["m.txt", "[a-\u{1f600}].txt"],
  ["\u{1f601}.txt", "[\u{1f600}-\u{1f602}].txt"],
  ["\u{1f601}.txt", "[[:alpha:]\u{1f600}-\u{1f602}].txt"],
  ["\u{1f600}.txt", "[[:alpha:]\u{1f600}].txt"],
  ["\u{1f600}.txt", "?.txt"],
  ["\u{1f600}.txt", "??.txt"],
  ["\u{1f600}.txt", "\u{1f600}.*"],
  ["\u{1f600}\u{1f600}.txt", "+(\u{1f600}).txt"],
  ["\u{1f600}\u{1f600}.txt", "+([\u{1f600}]).txt"],
  ["a\u{1f600}b", "a!(\u{1f601})b"],
  ["a\u{1f600}b", "a@(?|\u{1f600})b"],
  ["\u{1f600}", "{\u{1f600},\u{1f601}}"],
];

const pieces =
  "* * * ** ** / / / / a b . .. .yaml .yml yaml ? {a,b} {1..3} {a,} {,b} [ab] [!a] [a-c] !(a) @(a|b) *(a|b) +(1|a) ?(b) nested workflows self linked deep 1 .draft (".split(
    " ",
  );

const paths =
  "a.yaml .a.yaml workflows/a.yaml workflows/.x/a.yaml workflows/a/b/a.yaml a/b/nested/1/b/ ./a/../a.yaml /a/b/a.yaml a//b/ . ..".split(
    " ",
  );

export default {
  tree: { run: () => ({ files: TREE, links: LINKS }), cases: [{ name: "files and links" }] },
  expand: {
    run: expand,
    *cases({ random }) {
      for (const patterns of written) yield { name: patterns.join(" "), input: patterns };
      for (let i = 0; i < 300; i++) {
        const length = 1 + Math.floor(random() * 7);
        let pattern = "";
        for (let k = 0; k < length; k++) pattern += pieces[Math.floor(random() * pieces.length)];
        // Never above the directory the case made.
        if (pattern.startsWith("/") || pattern.includes("..")) continue;
        yield { input: [pattern] };
      }
      for (const name of ["[\u{1f600}]", "?", "??", "{\u{1f600},[[:alpha:]]-1}"])
        yield { input: [`templates/${name}.md`] };
    },
  },
  // `path.posix.matchesGlob`, which the configuration's authoring checks use. `times` repeats the pattern.
  match: {
    run: ({ path, pattern, times }) => posix.matchesGlob(path, pattern.repeat(times ?? 1)),
    *cases({ random }) {
      const pick = (list) => list[Math.floor(random() * list.length)];
      for (const patterns of written.slice(0, 48))
        for (const pattern of patterns) if (!pattern.includes("$DIR")) yield { input: { path: pick(paths), pattern } };
      for (let i = 0; i < 400; i++) {
        let pattern = "";
        for (let k = 1 + Math.floor(random() * 7); k > 0; k--) pattern += pick(pieces);
        yield { input: { path: pick(paths), pattern } };
      }
      for (const [path, pattern] of astral) yield { input: { path, pattern } };
      // Every alternative is read before the first is tried, also one that is no pattern.
      for (const pattern of ["{x-1,[[:alpha:]]-1}", "{x-1,a/[[:alpha:]]-1}", "{y,x-1}"])
        yield { input: { path: "x-1", pattern } };
      for (const [pattern, times] of [
        ["a", 65536],
        ["a", 65537],
        ["\u{1f600}", 32768],
        ["\u{1f600}", 32769],
        ["a{b,c}", 20000],
      ])
        yield { name: `${pattern} x ${times}`, input: { path: "a", pattern, times } };
      // Several `**`: Node looks for the parts between them in fewer places than there are.
      const segments = (list, length) => Array.from({ length }, () => pick(list)).join("/");
      for (const [path, pattern] of [
        ["a/b/c/d/e", "**/a/b/c/**/d/**"],
        ["a/b/c/e", "**/a/b/**/c/**/e"],
        ["a/.b", "**/a/**/.b"],
        ["x/a/y/.b", "x/**/a/**/.b"],
        [`${"a/".repeat(203)}b`, `${"**/a/".repeat(202)}**`],
      ])
        yield { input: { path, pattern } };
      for (let i = 0; i < 400; i++) {
        const path = segments(["a", "b", "c", "a", "b", ".d"], 2 + Math.floor(random() * 6)) + pick(["", "", "/"]);
        const pattern = segments(["a", "b", "c", "*", "**", "**", "**", ".d"], 3 + Math.floor(random() * 6));
        yield { input: { path, pattern } };
      }
    },
  },
  "match-windows": {
    run: ({ path, pattern }) => win32.matchesGlob(path, pattern),
    cases: [
      ["C:\\w\\templates\\a.md", "C:\\w\\templates\\*.md"],
      ["c:\\w\\templates\\a.md", "C:\\w\\templates\\*.md"],
      ["C:\\w\\templates\\a\\b.md", "C:/w/templates/**/*.md"],
      ["C:\\..\\a.md", "C:\\*.md"],
      ["\\\\host\\share\\a.md", "\\\\host\\share\\*.md"],
      ["D:\\a.md", "C:\\*.md"],
    ].map(([path, pattern]) => ({ input: { path, pattern } })),
  },
};
