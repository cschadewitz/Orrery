// Records what Node's path functions answer: node rust/vectors/node_path/generate.mjs [cases] [seed]
// Prints one JSON array per line: [variant, function, cwd, args, answer].
import path from "node:path";

const cases = Number(process.argv[2] ?? 1200);
let state = Number(process.argv[3] ?? 7) >>> 0;
const random = () => {
  state = (state + 0x6d2b79f5) >>> 0;
  let t = Math.imul(state ^ (state >>> 15), 1 | state);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const pick = (list) => list[Math.floor(random() * list.length)];

const pieces = {
  posix: ["/", "/", "/", ".", "..", "a", "b", "A", "ab", "a.b", ".git", "x.", "é", "😀", "\\", " ", ":", "c:"],
  win32: [
    "/",
    "\\",
    "\\",
    "\\",
    "\\\\",
    ".",
    "..",
    "a",
    "b",
    "A",
    "ab",
    "a.b",
    ".git",
    "x.",
    "é",
    "É",
    "İ",
    "ß",
    "😀",
    " ",
    ":",
    "C:",
    "c:",
    "D:",
    "CON",
    "con:",
    "COM1:",
    "COM¹:",
    "?",
    "nul",
    "server",
    "share",
    "\\\\?\\",
    "\\\\.\\",
  ],
};
const cwds = {
  posix: ["/", "/work", "/work/é b", "/a/b"],
  win32: ["C:\\", "C:\\work", "c:\\a\\é b", "D:\\a", "\\\\server\\share\\a"],
};
const text = (variant) => {
  let out = "";
  for (let n = Math.floor(random() * 7); n > 0; n -= 1) out += pick(pieces[variant]);
  return out;
};
/** Two paths that share a start, so that `relative` has something to find. */
const pair = (variant) => {
  const start = random() < 0.7 ? text(variant) : "";
  return [start + text(variant), start + text(variant)];
};
const functions = {
  normalize: (v) => [text(v)],
  join: (v) => Array.from({ length: Math.floor(random() * 4) }, () => text(v)),
  resolve: (v) => Array.from({ length: Math.floor(random() * 4) }, () => text(v)),
  relative: pair,
  dirname: (v) => [text(v)],
  basename: (v) => (random() < 0.5 ? [text(v)] : ((p) => [p, p.slice(Math.floor(random() * p.length))])(text(v))),
  extname: (v) => [text(v)],
  isAbsolute: (v) => [text(v)],
};
for (let i = 0; i < cases; i += 1) {
  const variant = pick(["posix", "win32"]);
  const name = pick(Object.keys(functions));
  const args = functions[name](variant);
  if (args.some((arg) => !arg.isWellFormed())) continue;
  const cwd = pick(cwds[variant]);
  process.cwd = () => cwd;
  const answer = path[variant][name](...args);
  if (typeof answer === "string" && !answer.isWellFormed()) continue;
  console.log(JSON.stringify([variant, name, cwd, args, answer]));
}
