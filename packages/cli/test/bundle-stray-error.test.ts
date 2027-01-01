/** The bundled program reports what escapes a command as `main.ts` does: a daemon goes on, any other command fails. */
import { execFile, spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";
import { afterAll, beforeAll, expect, it } from "vitest";

const BUILD_DAEMON = fileURLToPath(new URL("../../app/scripts/build-daemon.js", import.meta.url));

/**
 * Loaded before the program: once the command has written its first line, an error is thrown off a
 * callback of nobody's, which is what an `error` event without a listener is.
 */
const STRAY = `
const write = process.stdout.write.bind(process.stdout);
let thrown = false;
process.stdout.write = (...args) => {
  if (!thrown) {
    thrown = true;
    setImmediate(() => {
      throw new Error("stray from the test");
    });
  }
  return write(...args);
};
`;

let dir: string;
let bundle: string;
let stray: string;
beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-stray-"));
  bundle = join(dir, "bundle", "orrery-daemon.mjs");
  stray = join(dir, "stray.mjs");
  await writeFile(stray, STRAY);
  await promisify(execFile)(process.execPath, [BUILD_DAEMON, "--outfile", bundle]);
}, 120_000);
afterAll(() => rm(dir, { recursive: true, force: true }));

async function program(...args: string[]): Promise<{ code: number | null; said: string; logged: string }> {
  const child = spawn(process.execPath, ["--import", pathToFileURL(stray).href, bundle, ...args], {
    env: { ...process.env, HOME: dir },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let [said, logged] = ["", ""];
  child.stdout.on("data", (chunk) => (said += String(chunk)));
  child.stderr.on("data", (chunk) => (logged += String(chunk)));
  const code = await new Promise<number | null>((resolve) => child.once("close", resolve));
  return { code, said, logged };
}

// On Windows the bundle needs its native addons beside it, which this does not build.
it.skipIf(process.platform === "win32")(
  "logs an error that escapes `serve` and goes on",
  async () => {
    // `--help` ends the command by itself: what is asked is only whether the error ended it first.
    const { code, said, logged } = await program("serve", "--help");
    expect(said).toContain("usage: orrery serve");
    expect(logged).toContain("uncaught exception");
    expect(logged).toContain("stray from the test");
    expect(code).toBe(0);
  },
  60_000,
);

it.skipIf(process.platform === "win32")(
  "logs an error that escapes any other command and fails",
  async () => {
    const { code, said, logged } = await program("run", "--help");
    expect(said).toContain("usage: orrery run");
    expect(logged).toContain("uncaught exception");
    expect(logged).toContain("stray from the test");
    expect(code).toBe(1);
  },
  60_000,
);
