/** Which platform and architecture a program is for, read from the program itself. */
import { closeSync, openSync, readSync } from "node:fs";

const ELF = { 0x3e: "x64", 0xb7: "arm64" };
const PE = { 0x8664: "x64", 0xaa64: "arm64" };
const MACH_O = { 0x01000007: "x64", 0x0100000c: "arm64" };

export const NATIVE_TARGETS = ["linux", "darwin", "win32"].flatMap((platform) =>
  ["x64", "arm64"].map((arch) => `${platform}-${arch}`),
);

/** `linux-x64`, `darwin-arm64`, `win32-x64`…, as `process.platform` and `process.arch` name them. */
export function nativeTarget(file) {
  const head = Buffer.alloc(4096);
  const fd = openSync(file, "r");
  try {
    readSync(fd, head, 0, head.length, 0);
  } finally {
    closeSync(fd);
  }
  let platform;
  let arch;
  if (head.readUInt32BE(0) === 0x7f454c46) [platform, arch] = ["linux", ELF[head.readUInt16LE(18)]];
  else if (head.readUInt32LE(0) === 0xfeedfacf) [platform, arch] = ["darwin", MACH_O[head.readUInt32LE(4)]];
  else if (head.toString("latin1", 0, 2) === "MZ") {
    const pe = head.readUInt32LE(0x3c);
    if (pe + 6 <= head.length && head.toString("latin1", pe, pe + 4) === "PE\0\0")
      [platform, arch] = ["win32", PE[head.readUInt16LE(pe + 4)]];
  }
  if (!platform || !arch) throw new Error(`${file} is not a program for a platform Orrery ships`);
  return `${platform}-${arch}`;
}
