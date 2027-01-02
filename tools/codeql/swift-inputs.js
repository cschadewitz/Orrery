// What CodeQL's Swift scan reads (`.github/workflows/codeql.yml`). The scan builds OrreryKit on a
// Mac runner, and those queue for up to an hour, so a pull request may reuse main's results when
// every file the scan can read is the same as in a commit main has scanned.
//
// The answer is a digest of those files as Git stores them, not a list of changed paths: equal
// digests mean equal inputs, whatever the two commits' history. Whether main's results for them may
// be reused is decided in tools/codeql/swift-results.js. The patterns are wider than the build on purpose. Anything
// that keeps the list from being complete (a symbolic link or a submodule among the inputs, or any
// Git error) throws, and the CLI exits non-zero: the workflow then scans.
//
//   node tools/codeql/swift-inputs.js <commit>   prints the digest
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";

export const SWIFT_INPUTS = [
  // The phone app: its sources (the generated ones are checked in), package and build settings.
  /^apps\/ios\//,
  // Swift, or something CodeQL would build as Swift, anywhere else.
  /\.swift$/i,
  /(^|\/)Package(@[^/]*)?\.(swift|resolved)$/i,
  /\.(xcodeproj|xcworkspace)\//i,
  /\.(xcconfig|modulemap)$/i,
  /(^|\/)(Podfile|Podfile\.lock|Cartfile|Cartfile\.resolved|\.swift-version|project\.yml)$/,
  // What changes a checkout's bytes or brings in other code.
  /(^|\/)\.gitattributes$/,
  /^\.gitmodules$/,
  // How the scan is configured, and this file.
  /^\.github\/workflows\/codeql\.yml$/,
  /^\.github\/codeql\//,
  /^tools\/codeql\//,
];

/** Every file the scan can read at `commit`. Throws when that cannot be told. */
export function swiftInputs(repo, commit) {
  const out = execFileSync("git", ["--no-replace-objects", "ls-tree", "-r", "-z", "--full-tree", commit], {
    cwd: repo,
    stdio: ["ignore", "pipe", "pipe"],
    maxBuffer: 64 * 1024 * 1024,
    timeout: 60_000,
  });
  const inputs = [];
  for (const line of out.toString("utf8").split("\0").filter(Boolean)) {
    const [, mode, type, oid, path] = /^(\d{6}) (\w+) ([0-9a-f]+)\t([\s\S]+)$/.exec(line) ?? [];
    if (!path) throw new Error("unreadable tree entry");
    if (type !== "blob") throw new Error(`${path} is not a file: what the scan reads cannot be listed`);
    if (!SWIFT_INPUTS.some((pattern) => pattern.test(path))) continue;
    if (mode === "120000") throw new Error(`${path} is a symbolic link: what the scan reads cannot be listed`);
    inputs.push({ mode, oid, path });
  }
  if (!inputs.length) throw new Error("no Swift scan inputs found");
  return inputs;
}

export function inputsDigest(inputs) {
  const hash = createHash("sha256");
  for (const line of inputs.map(({ mode, oid, path }) => `${mode} ${oid} ${path}\0`).sort()) hash.update(line);
  return hash.digest("hex");
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const [commit] = process.argv.slice(2);
  if (!commit) {
    console.error("usage: node tools/codeql/swift-inputs.js <commit>");
    process.exit(2);
  }
  process.stdout.write(`${inputsDigest(swiftInputs(process.cwd(), commit))}\n`);
}
