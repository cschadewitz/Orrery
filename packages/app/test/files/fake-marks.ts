/** Marks for another system than the one a test runs on (#2542): what was written, by path. */
import type { MarkTools } from "../../src/main/files/marks.js";

export function fakeMarks(platform: NodeJS.Platform): MarkTools & { written: Map<string, string> } {
  const written = new Map<string, string>();
  return {
    platform,
    written,
    writeStream: (path, text) => Promise.resolve(void written.set(path, text)),
    readStream: (path) => Promise.resolve(written.get(path) ?? ""),
    xattr: ([how, , ...rest]) => {
      if (how === "-w") written.set(rest[1]!, rest[0]!);
      return Promise.resolve(how === "-w" ? "" : (written.get(rest[0]!) ?? ""));
    },
  };
}

/** A system that has marks, on a disk that keeps none. */
export const refusedMarks = (platform: "win32" | "darwin"): MarkTools => ({
  ...fakeMarks(platform),
  writeStream: () => Promise.reject(new Error("no streams here")),
  xattr: () => Promise.reject(new Error("no attributes here")),
});
