// Records what Node's `path` module answers, for the port in crates/orrery-sys/src/path.rs.
//
//   node rust/vectors/sys/path.mjs > rust/vectors/sys/path.json
//
// Every answer here is the same wherever it is recorded: `resolve` and `relative` are only given paths
// that do not need the working directory.
import path from "node:path";

const posix = [
  "", ".", "..", "/", "//", "///", "a", "/a", "a/", "/a/", "a//b", "./a", "../a", "a/..", "a/../..", "a/../../b",
  "/..", "/../a", "/a/b/../c", "/a/./b/./c/", "a/b/c/../../..", "a/b/c/../../../", "./", "../", "./..", "../../..",
  "é", "é/..", "é/a/..", "/é/ü/../x", "日本/語/../x", "a/..é", "..a", "...", ".../a", "a/...", "a.b", "a.b.c", ".a",
  ".a.b", "a.", "a..", "/a.b/c", "/a.b/", "/a/.b", "/a/b.txt/", "/a/b.txt//", "a/b.txt", "//a//b//", "//server/share",
  "a\\b", "C:\\x", "/x y/z", "/tmp/orrery-1/store/executions/a.json", " ", "/ ", "a/ /b", "/a/..", "//a", "//a/..",
  "/a//", "😀/..", "😀.txt", "/😀/b", "..//..", "../a/..", "x/../", "/x/../", "x/./", "a/b/", "..", "...a", "a...",
];
const win32 = [
  "", ".", "..", "/", "\\", "\\\\", "//", "a", "C:", "C:\\", "C:/", "c:a", "C:a\\b", "C:\\a", "C:\\a\\", "C:/a/b/../c",
  "C:\\a\\..\\..\\b", "C:..", "C:..\\a", "C:.", "\\a", "/a/b", "\\\\server\\share", "\\\\server\\share\\",
  "\\\\server\\share\\a\\..\\b", "//server/share/a", "\\\\server", "\\\\server\\", "\\\\server\\\\share", "\\\\.\\pipe\\x",
  "\\\\.\\PHYSICALDRIVE0", "\\\\?\\C:\\a\\..\\b", "\\\\?\\C:\\", "\\\\?\\COM1:", "\\\\?\\COM1:\\a", "\\\\.\\COM1:x", "CON", "CON:",
  "con:a", "NUL", "NULx", "CON1", "LPT1:", "COM\u00b9:", "aux.txt", "a\\CON:", "a:b", "ab:c", "a:b:c", "a/b:c", "./c:/x",
  "a/../c:/x", "a/../C:", "x:\\", "é\\..", "C:\\é\\ü", "C:\\İx\\y", "a\\b", "a/b\\c", "a\\\\b", "..\\a", "a\\..\\..", "...\\a",
  "C:\\a.b", "C:.a", "C:a.b", "C:\\.a", "C:\\a.b\\", "a.b\\c", ".a.b", "D:\\x\\y", "d:\\x", "C:\\Users\\A B\\.orrery\\store",
  " ", "C:\\ ", "\\\\\\a", "\\\\\\\\a\\b", "//a", "1:\\a", "\\\\?\\UNC\\server\\share\\a", "C:\\😀\\b.txt", "/", "x\\", "\\x\\",
  "C:\\\\a", "C:\\a\\\\b\\", ":", "a:", "a\\b:", "a:\\", "aa:\\b", "Z:", "😀:\\a", "C:\\a:b", "b:/", "\\\\a/b/c",
];
const suffixes = ["", ".b", ".txt", ".json", "b", "a", "é", "/", ".", "b.txt", "a.b"];

const one = (p, paths) =>
  paths.map((path) => ({
    path,
    normalize: p.normalize(path),
    absolute: p.isAbsolute(path),
    dirname: p.dirname(path),
    basename: p.basename(path),
    without: suffixes.map((suffix) => p.basename(path, suffix)),
    extname: p.extname(path),
    parse: p.parse(path),
  }));

// A third of the pairs is enough to meet every kind of path on both sides.
const pairs = (paths) => paths.flatMap((a, i) => paths.filter((_, j) => (i + j) % 3 === 0).map((b) => [a, b]));
const whole = (p, path) => p.isAbsolute(path) && (p === path.posix || p.parse(path).root.length > 1 || p.sep === "/");

const record = (p, paths) => {
  const full = paths.filter((path) => whole(p, path));
  return {
    one: one(p, paths),
    suffixes,
    join: pairs(paths).map(([a, b]) => [a, b, p.join(a, b)]),
    join3: paths.flatMap((a, i) => [[a, paths[(i * 7 + 3) % paths.length], paths[(i * 5 + 1) % paths.length]]])
      .map((parts) => [parts, p.join(...parts)]),
    resolve: full.flatMap((a, i) => paths.filter((_, j) => (i + j) % 3 === 0).map((b) => [a, b]))
      // A drive with no root on it asks for that drive's working directory.
      .filter(([a, b]) => p.sep === "/" || !/^[A-Za-z]:(?![\\/])/.test(b) || b[0].toLowerCase() === a[0].toLowerCase())
      .filter(([a]) => p.sep === "/" || /^([A-Za-z]:[\\/]|[\\/]{2}[^\\/]+[\\/]+[^\\/])/.test(a))
      .map(([a, b]) => [a, b, p.resolve(a, b)]),
    relative: pairs(full.filter((a) => p.sep === "/" || /^([A-Za-z]:[\\/]|[\\/]{2}[^\\/]+[\\/]+[^\\/])/.test(a)))
      .map(([a, b]) => [a, b, p.relative(a, b)]),
    namespaced: full.filter((a) => p.sep === "/" || /^([A-Za-z]:[\\/]|[\\/]{2}[^\\/]+[\\/]+[^\\/])/.test(a))
      .map((a) => [a, p.toNamespacedPath(a)]),
  };
};

process.stdout.write(`${JSON.stringify({ posix: record(path.posix, posix), win32: record(path.win32, win32) })}\n`);
