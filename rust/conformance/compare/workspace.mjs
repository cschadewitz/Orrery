/** The store both daemons are given: the demo's, written by the TypeScript command line. */
import { execFileSync } from "node:child_process";
import { createDecipheriv } from "node:crypto";
import { cpSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, rmSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const CLI = fileURLToPath(new URL("../../../packages/cli/dist/main.js", import.meta.url));

const copy = (from, to) => {
  rmSync(to, { recursive: true, force: true });
  // `cpSync` gives directories the default mode, and a daemon refuses a private one that is open.
  if (process.platform === "win32")
    cpSync(from, to, { recursive: true, preserveTimestamps: true, verbatimSymlinks: true });
  else execFileSync("cp", ["-a", from, to]);
};

/**
 * Where one comparison works: `at` holds the `workspace` and the `home` a daemon is given, `kept` the
 * copy both start from. The demo is made at the very path it is used at, because its configuration and
 * events hold that path, and its keys are in that home.
 */
export function demoStore(dir) {
  const [at, kept] = [join(dir, "at"), join(dir, "kept")];
  const [workspace, home] = [join(at, "workspace"), join(at, "home")];
  if (!existsSync(kept)) {
    rmSync(at, { recursive: true, force: true });
    mkdirSync(home, { recursive: true });
    execFileSync(process.execPath, [CLI, "demo", "--dir", workspace, "--quiet"], {
      env: { PATH: process.env.PATH, LANG: "C.UTF-8", HOME: home },
      stdio: ["ignore", "ignore", "inherit"],
    });
    copy(at, kept);
  }
  // What was in the store before, so that a comparison can tell the files a daemon added.
  const before = new Set(contents(join(kept, "workspace")).map(({ step }) => step));
  return { workspace, home, before, restore: () => copy(kept, at) };
}

/** Files whose content is a secret or a lock of the moment: only that they exist is compared. */
const OPAQUE = [
  /^auth\//,
  /\/\.execution-key(\.sqlite)?$/,
  /\.lock\//,
  /^\.orrery\/\.store-writers\//,
  /\.sqlite(-wal|-shm)?$/,
];

/** The key files of a directory of encrypted records, the newer first (packages/store/src/protected-file.ts). */
const KEYS = [".execution-key.sqlite", ".execution-key"];

/** What an encrypted record says, since its bytes differ each time it is written. */
function decrypted(path, text) {
  const dir = dirname(path);
  const key = KEYS.map((name) => join(dir, name)).find((name) => existsSync(name));
  const record = JSON.parse(text);
  const decipher = createDecipheriv("aes-256-gcm", readFileSync(key), Buffer.from(record.nonce, "base64"));
  decipher.setAAD(Buffer.from(`orca:protected-execution:v1:${basename(dir)}:${basename(path)}`));
  decipher.setAuthTag(Buffer.from(record.tag, "base64"));
  const plain = Buffer.concat([decipher.update(Buffer.from(record.ciphertext, "base64")), decipher.final()]);
  return { ...record, nonce: "", tag: "", ciphertext: lines(plain.toString("utf8")) };
}

/** Everything under `path`, by name: its mode and content, as `[{ step, value }]`. */
export function contents(path) {
  const found = [];
  const visit = (dir) => {
    for (const name of readdirSync(join(path, dir)).sort()) {
      const file = dir ? `${dir}/${name}` : name;
      const stat = lstatSync(join(path, file));
      const mode = (stat.mode & 0o7777).toString(8);
      if (stat.isDirectory()) {
        found.push({ step: `store: ${file}/`, value: { mode } });
        visit(file);
      } else if (stat.isSymbolicLink())
        found.push({ step: `store: ${file}`, value: { link: readlinkSync(join(path, file)) } });
      else if (OPAQUE.some((pattern) => pattern.test(file))) found.push({ step: `store: ${file}`, value: { mode } });
      else {
        const text = readFileSync(join(path, file), "utf8");
        const sealed = text.startsWith('{"version":1,"algorithm":"aes-256-gcm"');
        const value = sealed ? { mode, sealed: decrypted(join(path, file), text) } : { mode, lines: lines(text) };
        found.push({ step: `store: ${file}`, value });
      }
    }
  };
  visit("");
  return found;
}

/** A file's lines, each JSON value parsed so a difference in it has a path. */
function lines(text) {
  return text.split("\n").map((line) => {
    if (!/^[[{]/.test(line)) return line;
    try {
      const value = JSON.parse(line);
      return JSON.stringify(value) === line ? value : line;
    } catch {
      return line;
    }
  });
}
