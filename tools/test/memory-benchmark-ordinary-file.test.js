/**
 * Reading a file another program wrote, up to a limit that is held while it is read (#1392):
 * tools/benchmarks/memory/ordinary-file.js, and the two readers of qualify.js that use it.
 * The files here are made up and small, and so are the limits. Nothing here asks jq: these
 * tests run wherever `pnpm test` does.
 */
import {
  closeSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterAll, describe, expect, it } from "vitest";

import { atMost, ordinaryFile } from "../benchmarks/memory/ordinary-file.js";
import { ARTIFACT_BYTES, EVIDENCE_BYTES, readArtifact, readEvidence } from "../benchmarks/memory/qualify.js";
import { EVIDENCE_NAMES } from "../benchmarks/memory/report.js";

const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-ordinary-file-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const write = (name, bytes) => {
  const path = join(scratch, name);
  writeFileSync(path, bytes);
  return path;
};
const bytesOf = (length) => Buffer.from(Array.from({ length }, (_, at) => 65 + (at % 26)));
/** The code an attempt is thrown with, or `none` where it is not thrown. */
const codeOf = (attempt) => {
  try {
    attempt();
  } catch (error) {
    return error.code;
  }
  return "none";
};

describe("memory benchmark: a file read up to a limit", () => {
  it("takes at most one byte past the limit from a file, however much it holds", () => {
    const LIMIT = 8;
    for (const size of [LIMIT + 1, LIMIT + 2, 100, 3 * 1024 * 1024]) {
      const fd = openSync(write(`over-${size}`, bytesOf(size)), "r");
      try {
        expect([size, atMost(fd, LIMIT)]).toEqual([size, null]);
        // What is left of the file from where the read stopped: all of it but the limit and one byte.
        const rest = Buffer.alloc(size);
        let left = 0;
        for (let got; (got = readSync(fd, rest, left, size - left, null)) > 0;) left += got;
        expect([size, left]).toEqual([size, size - (LIMIT + 1)]);
      } finally {
        closeSync(fd);
      }
    }
  });

  it("gives the whole of a file that is within the limit", () => {
    // Under the limit, exactly at it, empty, and larger than is asked of a file at once.
    for (const [size, limit] of [
      [0, 0],
      [0, 8],
      [7, 8],
      [8, 8],
      [2 * 1024 * 1024 + 5, 2 * 1024 * 1024 + 5],
      [2 * 1024 * 1024 + 5, 4 * 1024 * 1024],
    ]) {
      const path = write(`within-${size}-${limit}`, bytesOf(size));
      const fd = openSync(path, "r");
      try {
        expect(atMost(fd, limit).equals(bytesOf(size))).toBe(true);
      } finally {
        closeSync(fd);
      }
      expect(ordinaryFile(path, limit).equals(bytesOf(size))).toBe(true);
    }
    expect(codeOf(() => ordinaryFile(write("one", bytesOf(1)), 0))).toBe("FAILED");
  });

  it("refuses a file over the limit by reading it, and not by the size it is said to have", () => {
    const path = write("nine", bytesOf(9));
    expect(codeOf(() => ordinaryFile(path, 8))).toBe("FAILED");
    expect(ordinaryFile(path, 9)).toEqual(bytesOf(9));
    // A limit is a whole number of bytes, or nothing is read.
    for (const limit of [-1, 1.5, Number.NaN, Infinity, "8", undefined, null]) {
      expect(() => ordinaryFile(path, limit)).toThrow("a limit is a whole number of bytes");
      expect(() => atMost(0, limit)).toThrow("a limit is a whole number of bytes");
    }
  });

  // A file that says a size it does not have: the system's own account of this process says
  // it holds no bytes, and gives some when it is read. Only Linux has it.
  it.runIf(process.platform === "linux")("holds the limit on a file that says it is empty and is not", () => {
    const path = "/proc/self/stat";
    expect([statSync(path).isFile(), statSync(path).size]).toEqual([true, 0]);
    expect(codeOf(() => ordinaryFile(path, 8))).toBe("FAILED");
    expect(ordinaryFile(path, 64 * 1024).length).toBeGreaterThan(8);
  });

  it("reads only an ordinary file itself", () => {
    const path = write("file", bytesOf(4));
    const link = join(scratch, "link");
    symlinkSync(path, link);
    expect(codeOf(() => ordinaryFile(link, 8))).toBe("ELOOP");
    expect(codeOf(() => ordinaryFile(scratch, 8))).toBe("EINVAL");
    expect(codeOf(() => ordinaryFile(join(scratch, "nowhere"), 8))).toBe("ENOENT");
  });

  it("holds the readers of a job's files and of an artifact to their limits", () => {
    expect(EVIDENCE_BYTES).toBe(64 * 1024 * 1024);
    expect(ARTIFACT_BYTES).toBe((EVIDENCE_NAMES.length + 2) * EVIDENCE_BYTES);
    expect(EVIDENCE_NAMES).toHaveLength(8);
    // An evidence file over the limit is a file that is not there, and the others are read.
    const dir = join(scratch, "evidence");
    mkdirSync(dir);
    const names = EVIDENCE_NAMES;
    names.forEach((name, at) => writeFileSync(join(dir, name), bytesOf(at === 0 ? 9 : 8)));
    expect(readEvidence(dir, { limit: 8 })).toEqual(
      Object.fromEntries(names.map((name, at) => [name, at === 0 ? null : bytesOf(8)])),
    );
    expect(readEvidence(dir, { limit: 9 })[names[0]]).toEqual(bytesOf(9));
    expect(readEvidence(dir)[names[0]]).toEqual(bytesOf(9));
    // An archive over the limit is not read, and that is no finding about it.
    const archive = write("artifact.zip", bytesOf(9));
    expect(codeOf(() => readArtifact(archive, { limit: 8 }))).toBe("FAILED");
    expect(readArtifact(archive, { limit: 9 })).toEqual(bytesOf(9));
    expect(readArtifact(archive)).toEqual(bytesOf(9));
  });
});
