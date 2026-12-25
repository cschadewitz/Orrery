// What the recorders share that keep a whole store as TypeScript writes it.
import crypto from "node:crypto";
import { chmod, mkdtemp, readdir, readFile, rm, stat } from "node:fs/promises";
import { syncBuiltinESMExports } from "node:module";
import os from "node:os";
import { join } from "node:path";

/** What the time is while a store is written. */
export const at = "2026-12-01T00:00:00.000Z";

/** Random numbers, the time, this process and this computer, the same on every run. */
async function sameEveryTime(work) {
  const real = { ...crypto };
  const { hostname } = os;
  const { random } = Math;
  let count = 0;
  const bytes = (size) => {
    const out = [];
    while (out.length < size) out.push(...crypto.createHash("sha256").update(`random ${count++}`).digest());
    return Buffer.from(out.slice(0, size));
  };
  const uuid = () => {
    const raw = bytes(16);
    raw[6] = (raw[6] & 0x0f) | 0x40;
    raw[8] = (raw[8] & 0x3f) | 0x80;
    const hex = raw.toString("hex");
    return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
  };
  const pid = Object.getOwnPropertyDescriptor(process, "pid");
  const RealDate = Date;
  globalThis.Date = class extends RealDate {
    constructor(...args) {
      super(...(args.length ? args : [RealDate.parse(at)]));
    }
    static now() {
      return RealDate.parse(at);
    }
  };
  Object.defineProperty(process, "pid", { value: 4_000_000, configurable: true, enumerable: true });
  crypto.randomBytes = bytes;
  crypto.randomUUID = uuid;
  os.hostname = () => "vectors";
  Math.random = () => bytes(4).readUInt32LE() / 2 ** 32;
  syncBuiltinESMExports();
  try {
    return await work();
  } finally {
    crypto.randomBytes = real.randomBytes;
    crypto.randomUUID = real.randomUUID;
    os.hostname = hostname;
    Math.random = random;
    globalThis.Date = RealDate;
    Object.defineProperty(process, "pid", pid);
    syncBuiltinESMExports();
  }
}

/** Every directory and file of `dir`, with what is in it. */
export async function tree(dir, prefix = "") {
  const out = [];
  for (const name of (await readdir(join(dir, prefix))).sort()) {
    const path = prefix ? `${prefix}/${name}` : name;
    const info = await stat(join(dir, path));
    const mode = info.mode & 0o777;
    if (info.isDirectory()) out.push({ path, mode }, ...(await tree(dir, path)));
    else out.push({ path, mode, bytes: (await readFile(join(dir, path))).toString("base64") });
  }
  return out;
}

/** `work(dir)` with a new private directory, which is gone afterwards. It writes the same on every run. */
export async function inNewDirectory(work) {
  return sameEveryTime(async () => {
    const dir = await mkdtemp(join(os.tmpdir(), "orrery-vectors-"));
    try {
      await chmod(dir, 0o700);
      return await work(dir);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
}
