/**
 * Reading a run's artifact (#1392, step 5: "The job's evidence" in
 * docs/performance/memory-benchmark/CREDENTIALS.md): an archive is data, and a file of it is
 * the bytes its directory names, whole, or it is not there.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterAll, describe, expect, it } from "vitest";

import { filesOf } from "../benchmarks/memory/artifact.js";
import { zipOf } from "./memory-benchmark-zip.js";

const scratch = mkdtempSync(join(tmpdir(), "orca-memory-artifact-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const limit = 1024 * 1024;
const text = (words) => Buffer.from(words, "utf8");
const report = text('{ "status": "holds" }\n');
const long = text("every row of it holds\n".repeat(400));
/** What the reader gives for the one file `name` of an archive of `entries`. */
const read = (entries, name = "report.json", options = { limit }) => filesOf(zipOf(entries), [name], options)[name];

describe("memory benchmark: the files of an artifact", () => {
  it("gives the bytes of the files it is asked for, by their whole names", () => {
    const zip = zipOf([
      { name: "report.json", bytes: report },
      { name: "evidence/boundary.json", bytes: long },
      { name: "stored.txt", bytes: long, method: 0, flags: 0 },
      { name: "empty.json", bytes: Buffer.alloc(0) },
      { name: "elsewhere.json", bytes: report, unix: false },
    ]);
    expect(
      filesOf(
        zip,
        ["report.json", "evidence/boundary.json", "stored.txt", "empty.json", "elsewhere.json", "boundary.json"],
        { limit },
      ),
    ).toEqual({
      "report.json": report,
      "evidence/boundary.json": long,
      "stored.txt": long,
      "empty.json": Buffer.alloc(0),
      "elsewhere.json": report,
      // A name is the whole of an entry's name: no directory is looked into for it.
      "boundary.json": null,
    });
    expect(filesOf(zip, [], { limit })).toEqual({});
    expect(filesOf(zipOf([]), ["report.json"], { limit })).toEqual({ "report.json": null });
  });

  it("reads what the zip program of the system makes", (context) => {
    if (spawnSync("zip", ["-v"]).status !== 0) return context.skip();
    writeFileSync(join(scratch, "report.json"), report);
    writeFileSync(join(scratch, "long.txt"), long);
    const made = spawnSync("zip", ["-q", "made.zip", "report.json", "long.txt"], { cwd: scratch });
    expect(made.status).toBe(0);
    const zip = spawnSync("cat", [join(scratch, "made.zip")], { maxBuffer: limit }).stdout;
    expect(filesOf(zip, ["report.json", "long.txt"], { limit })).toEqual({ "report.json": report, "long.txt": long });
  });

  it("has no file that is not an ordinary one, whole and as the directory says", () => {
    expect(read([{ name: "report.json", bytes: report }])).toEqual(report);
    // A link, a directory, a device, an entry with a password, a method it does not read.
    expect(read([{ name: "report.json", bytes: text("../../elsewhere"), mode: 0o120777 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: Buffer.alloc(0), mode: 0o040755 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: Buffer.alloc(0), mode: 0o020666 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: report, mode: 0 }])).toBeNull();
    expect(read([{ name: "dir/", bytes: Buffer.alloc(0), unix: false }], "dir/")).toBeNull();
    expect(read([{ name: "report.json", bytes: report, flags: 0x9 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: report, method: 12 }])).toBeNull();
    // More than the limit, by what the directory says.
    expect(read([{ name: "report.json", bytes: long }], "report.json", { limit: long.length })).toEqual(long);
    expect(read([{ name: "report.json", bytes: long }], "report.json", { limit: long.length - 1 })).toBeNull();
    // Bytes that are not what the directory says: another checksum, another size, either way.
    expect(read([{ name: "report.json", bytes: report, crc: 7 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: long, size: long.length - 1 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: long, size: long.length + 1 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: long, method: 0, flags: 0, size: 10 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: long, packed: 5 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: long, packed: 0xffff_fff0 }])).toBeNull();
    // Data that inflates to far more than the directory says is not inflated to its end.
    const bomb = Buffer.alloc(64 * 1024 * 1024);
    expect(read([{ name: "report.json", bytes: bomb, size: 10 }])).toBeNull();
    expect(read([{ name: "report.json", bytes: bomb }], "report.json", { limit })).toBeNull();
  });

  it("refuses an archive that holds a file it is asked for twice", () => {
    const twice = zipOf([
      { name: "report.json", bytes: report },
      { name: "other.json", bytes: long },
      { name: "other.json", bytes: long },
      { name: "report.json", bytes: text('{ "status": "open" }\n') },
    ]);
    expect(() => filesOf(twice, ["report.json"], { limit })).toThrow('the archive holds "report.json" more than once');
    // What it was not asked for is not looked at.
    expect(() => filesOf(twice, ["missing.json"], { limit })).not.toThrow();
  });

  it("refuses an archive whose directory it cannot read to the end", () => {
    const zip = zipOf([
      { name: "report.json", bytes: report },
      { name: "long.txt", bytes: long },
    ]);
    const changed = (change) => {
      const copy = Buffer.from(zip);
      change(copy, copy.length - 22);
      return () => filesOf(copy, ["report.json"], { limit });
    };
    expect(changed(() => {})).not.toThrow();
    expect(() => filesOf(Buffer.alloc(0), ["report.json"], { limit })).toThrow("does not end with the record");
    expect(() => filesOf(text("not an archive, only words of some length"), ["report.json"], { limit })).toThrow(
      "does not end with the record",
    );
    expect(() => filesOf(zip.subarray(0, zip.length - 1), ["report.json"], { limit })).toThrow(
      "does not end with the record",
    );
    // Words after the last record, said or not.
    expect(() => filesOf(Buffer.concat([zip, text("more")]), ["report.json"], { limit })).toThrow(
      "does not end with the record",
    );
    expect(() => filesOf(zipOf([{ name: "report.json", bytes: report }], { comment: "hello" }), [], { limit })).toThrow(
      "does not end with the record",
    );
    expect(changed((copy, end) => void copy.writeUInt16LE(1, end + 4))).toThrow("split over several files");
    expect(changed((copy, end) => void copy.writeUInt16LE(3, end + 10))).toThrow("split over several files");
    expect(
      changed((copy, end) => {
        copy.writeUInt16LE(0xffff, end + 8);
        copy.writeUInt16LE(0xffff, end + 10);
      }),
    ).toThrow("64-bit format");
    expect(changed((copy, end) => void copy.writeUInt32LE(0xffffffff, end + 16))).toThrow("64-bit format");
    expect(changed((copy, end) => void copy.writeUInt32LE(copy.readUInt32LE(end + 16) - 1, end + 16))).toThrow(
      "is not where its last record says",
    );
    // Fewer entries than the directory has room for, and something in it that is no entry.
    expect(
      changed((copy, end) => {
        copy.writeUInt16LE(1, end + 8);
        copy.writeUInt16LE(1, end + 10);
      }),
    ).toThrow("does not end where its last record starts");
    expect(changed((copy, end) => void copy.writeUInt32LE(0, copy.readUInt32LE(end + 16)))).toThrow(
      "holds something that is not an entry",
    );
    expect(changed((copy, end) => void copy.writeUInt16LE(60_000, copy.readUInt32LE(end + 16) + 28))).toThrow(
      "runs past its end",
    );
    expect(() => filesOf("report.json", ["report.json"], { limit })).toThrow("an archive is given as its bytes");
    expect(() => filesOf(zip, ["report.json"], {})).toThrow("a limit is a whole number of bytes");
  });

  it("gives a file whose place in the archive is not one as not there", () => {
    const zip = zipOf([{ name: "report.json", bytes: report }]);
    const end = zip.length - 22;
    const listed = zip.readUInt32LE(end + 16);
    const moved = (offset) => {
      const copy = Buffer.from(zip);
      copy.writeUInt32LE(offset, listed + 42);
      return filesOf(copy, ["report.json"], { limit })["report.json"];
    };
    expect(moved(0)).toEqual(report);
    // Into the directory, past the end, and onto bytes that are no entry's start.
    expect(moved(listed)).toBeNull();
    expect(moved(zip.length + 100)).toBeNull();
    expect(moved(4)).toBeNull();
  });

  it("gives a file whose own record is of another name or method as not there", () => {
    const zip = zipOf([
      { name: "report.json", bytes: report },
      { name: "second.json", bytes: text('{ "status": "open" }\n') },
    ]);
    const end = zip.length - 22;
    const listed = zip.readUInt32LE(end + 16);
    const second = zip.readUInt32LE(listed + 46 + "report.json".length + 42);
    const changed = (change) => {
      const copy = Buffer.from(zip);
      change(copy);
      return filesOf(copy, ["report.json", "second.json"], { limit });
    };
    const whole = changed(() => {});
    expect(whole["report.json"]).toEqual(report);
    // The directory's entry of one name put at the record of the other: a reader that goes by
    // the records would take these bytes for the other file's.
    expect(changed((copy) => void copy.writeUInt32LE(second, listed + 42))).toEqual({
      "report.json": null,
      "second.json": whole["second.json"],
    });
    // A record whose name differs by a byte, of another method, or that says it has a password.
    expect(changed((copy) => void (copy[30] ^= 1))["report.json"]).toBeNull();
    expect(changed((copy) => void copy.writeUInt16LE(0, 8))["report.json"]).toBeNull();
    expect(changed((copy) => void copy.writeUInt16LE(copy.readUInt16LE(6) | 0x1, 6))["report.json"]).toBeNull();
  });
});
