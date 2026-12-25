/**
 * Build the native addons the Windows x64 server bundle ships (tools/deploy/server-bundle.py
 * --native-dir), on Windows x64 with the installed MSVC.
 *
 *   node tools/packaged-windows/server-native-files.js --out DIR
 *
 * Node's headers and import library for the running Node version come from nodejs.org, each
 * checked against that version's SHASUMS256.txt. The addons use Node-API 8 only, so they load in
 * any Node 24 the bundle carries. The build itself is the desktop app's (diagnostics-native-package.js).
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { buildNativePackage } from "../../packages/app/scripts/diagnostics-native-package.js";

/** What a headless daemon loads; server-bundle.py's NATIVE_FILES. */
export const SERVER_NATIVE_FILES = Object.freeze(["first_run_windows.node", "hook_job.node", "owned_fs.node"]);
const MAX_BYTES = 16 * 1024 * 1024;

/** `bytes`, only if `sums` (a SHASUMS256.txt) lists `name` exactly once with their digest. */
export function checkedInput(name, bytes, sums) {
  const listed = sums.split(/\r?\n/).filter((line) => /^[0-9a-f]{64} {2}/.test(line) && line.slice(66) === name);
  if (listed.length !== 1 || createHash("sha256").update(bytes).digest("hex") !== listed[0].slice(0, 64))
    throw new Error(`${name} does not match Node's SHASUMS256.txt`);
  return bytes;
}

async function download(url) {
  for (let attempt = 1; ; attempt++) {
    try {
      const response = await fetch(url, { signal: AbortSignal.timeout(60_000) });
      if (!response.ok) throw new Error(`${url} answered ${response.status}`);
      const bytes = Buffer.from(await response.arrayBuffer());
      if (bytes.length > MAX_BYTES) throw new Error(`${url} is larger than expected`);
      return bytes;
    } catch (error) {
      if (attempt === 3) throw error;
      await new Promise((done) => setTimeout(done, attempt * 2_000));
    }
  }
}

async function main(out) {
  if (process.platform !== "win32" || process.arch !== "x64") throw new Error("Windows x64 only");
  const version = process.version;
  const base = `https://nodejs.org/dist/${version}`;
  const scratch = mkdtempSync(join(tmpdir(), "orrery-server-native-"));
  try {
    const sums = (await download(`${base}/SHASUMS256.txt`)).toString("utf8");
    const archive = `node-${version}-headers.tar.gz`;
    for (const name of [archive, "win-x64/node.lib"]) {
      const bytes = checkedInput(name, await download(`${base}/${name}`), sums);
      mkdirSync(dirname(join(scratch, name)), { recursive: true });
      writeFileSync(join(scratch, name), bytes);
    }
    // Windows' own tar: Git's reads a drive letter as a remote host.
    execFileSync(join(process.env.SystemRoot ?? "C:\\Windows", "System32", "tar.exe"), ["-xzf", archive], {
      cwd: scratch,
    });
    const headers = join(scratch, `node-${version}`);
    mkdirSync(join(headers, "x64"));
    copyFileSync(join(scratch, "win-x64", "node.lib"), join(headers, "x64", "node.lib"));
    buildNativePackage({ arch: "x64", headers });
    const built = fileURLToPath(new URL("../../packages/app/dist/diagnostics-native/win32-x64/", import.meta.url));
    mkdirSync(out, { recursive: true });
    for (const name of SERVER_NATIVE_FILES) {
      copyFileSync(join(built, name), join(out, name));
      const digest = createHash("sha256")
        .update(readFileSync(join(out, name)))
        .digest("hex");
      console.log(`${digest}  ${name}`);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const { values } = parseArgs({ options: { out: { type: "string" } } });
    if (!values.out) throw new Error("usage: server-native-files.js --out DIR");
    await main(resolve(values.out));
  } catch (error) {
    // The toolchain's own output is what makes a failed build fixable.
    const detail = [error?.message, error?.stdout?.toString(), error?.stderr?.toString()].filter(Boolean).join("\n");
    console.error(`server-native-files: ${detail.slice(-8000)}`);
    process.exitCode = 1;
  }
}
