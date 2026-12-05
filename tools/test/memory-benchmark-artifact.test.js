/**
 * Reading a run's artifact (#1392, step 5: "The job's evidence" in
 * docs/performance/memory-benchmark/CREDENTIALS.md): an archive is data, and a file of it is
 * the bytes every record of the archive names for it, whole, or it is not there.
 *
 * The archives are made up, in memory (memory-benchmark-zip.js). None is a run's artifact.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterAll, describe, expect, it } from "vitest";

import { deflateRawSync } from "node:zlib";

import { DOS_HOSTS, filesOf } from "../benchmarks/memory/artifact.js";
import { extraField, zipOf } from "./memory-benchmark-zip.js";

const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-artifact-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const limit = 1024 * 1024;
const text = (words) => Buffer.from(words, "utf8");
const report = text('{ "status": "holds" }\n');
const long = text("every row of it holds\n".repeat(400));
/** The two forms that are read: as a stream, with a descriptor behind the data, and in place. */
const STREAM = { flags: 0x8 };
const PLACE = { flags: 0 };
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
  it("reads an entry only where its records say the same of it, in both forms", () => {
    const entry = (form, more) => [{ name: "report.json", bytes: long, ...form, ...more }];
    for (const form of [STREAM, PLACE]) expect(read(entry(form))).toEqual(long);
    for (const method of [0, 8]) expect(read(entry(STREAM, { method }))).toEqual(long);
    for (const method of [0, 8]) expect(read(entry(PLACE, { method }))).toEqual(long);
    const packed = deflateRawSync(long).length;
    // In place: the record in front of the data says what the directory says, each of the three.
    for (const [field, value] of Object.entries({ crc: 7, packed: packed + 1, size: long.length - 1 }))
      expect([field, read(entry(PLACE, { local: { [field]: value } }))]).toEqual([field, null]);
    // The three left at zero, as a stream leaves them, with no descriptor to give them.
    expect(read(entry(PLACE, { local: { crc: 0, packed: 0, size: 0 } }))).toBeNull();
    // And no flag for a descriptor that is there is an entry in place: what follows is not its.
    expect(read(entry(PLACE, { descriptor: true }))).toEqual(long);
    // As a stream: nothing in front of the data, each of the three.
    for (const [field, value] of Object.entries({ crc: 7, packed, size: long.length }))
      expect([field, read(entry(STREAM, { local: { [field]: value } }))]).toEqual([field, null]);
    // The descriptor says what the directory says, each of the three, and has its signature.
    for (const [field, value] of Object.entries({ crc: 7, packed: packed + 1, size: long.length - 1 }))
      expect([field, read(entry(STREAM, { descriptor: { [field]: value } }))]).toEqual([field, null]);
    expect(read(entry(STREAM, { descriptor: { signature: false } }))).toBeNull();
    expect(read(entry(STREAM, { descriptor: { signature: 0x08074b51 } }))).toBeNull();
    expect(read(entry(STREAM, { descriptor: false }))).toBeNull();
    // The flags, the method and the version needed of the two records are the same.
    expect(read(entry(STREAM, { local: { flags: 0x808 } }))).toBeNull();
    expect(read(entry(PLACE, { local: { flags: 0x8 } }))).toBeNull();
    expect(read(entry(PLACE, { method: 0, local: { method: 8 } }))).toBeNull();
    expect(read(entry(STREAM, { local: { needed: 10 } }))).toBeNull();
    expect(read(entry(STREAM, { local: { name: "repord.json" } }))).toBeNull();
  });

  it("takes the whole of the span the records give for the data, and no less", () => {
    const some = Buffer.from([0x41, 0x42, 0x43]);
    for (const form of [STREAM, PLACE]) {
      // A deflated stream that ends before the span does: the bytes behind it are no one's.
      expect(read([{ name: "report.json", bytes: long, ...form, pad: some }])).toBeNull();
      expect(read([{ name: "report.json", bytes: long, ...form, pad: Buffer.alloc(1) }])).toBeNull();
      // The same where the span is larger than what one read of the stream takes in.
      const noise = Buffer.alloc(300_000);
      for (let i = 0; i < noise.length; i++) noise[i] = (i * 7919 + (i >> 3) * 104_729) & 0xff;
      expect(read([{ name: "report.json", bytes: noise, ...form }])).toEqual(noise);
      expect(read([{ name: "report.json", bytes: noise, ...form, pad: some }])).toBeNull();
      // A second stream behind the first is bytes behind it like any others.
      expect(read([{ name: "report.json", bytes: report, ...form, pad: deflateRawSync(long) }])).toBeNull();
      // A stored file's span is its size.
      expect(read([{ name: "report.json", bytes: long, ...form, method: 0, pad: some }])).toBeNull();
      // A stream cut short of its end.
      const cut = deflateRawSync(long).length - 2;
      expect(read([{ name: "report.json", bytes: long, ...form, packed: cut }])).toBeNull();
      expect(read([{ name: "report.json", bytes: long, ...form, method: 8, packed: 0 }])).toBeNull();
    }
  });

  it("has no file whose entry says it is not an ordinary one, on Unix or elsewhere", () => {
    const file = (more) => read([{ name: "report.json", bytes: report, ...more }]);
    // Made on a system that keeps DOS attributes: a file unless they say otherwise.
    for (const host of DOS_HOSTS) {
      expect([host, file({ host })]).toEqual([host, report]);
      expect([host, file({ host, dos: 0x20 })]).toEqual([host, report]);
      expect([host, file({ host, dos: 0x10 })]).toEqual([host, null]);
      expect([host, file({ host, dos: 0x08 })]).toEqual([host, null]);
      expect([host, file({ host, dos: 0x30 })]).toEqual([host, null]);
    }
    expect(read([{ name: "dir/", bytes: Buffer.alloc(0), unix: false, dos: 0x10 }], "dir/")).toBeNull();
    expect(read([{ name: "dir", bytes: Buffer.alloc(0), unix: false, dos: 0x10 }], "dir")).toBeNull();
    // Made on Unix: the mode says a regular file, and the DOS attributes do not say otherwise.
    expect(file({ dos: 0x20 })).toEqual(report);
    expect(file({ dos: 0x10 })).toBeNull();
    expect(file({ dos: 0x08 })).toBeNull();
    // Made on a system whose attributes this does not know.
    for (const host of [1, 2, 7, 19, 255]) expect([host, file({ host })]).toEqual([host, null]);
  });

  it("has no file that needs more than it reads: a flag, a version, the 64-bit format", () => {
    const file = (more) => read([{ name: "report.json", bytes: long, ...more }]);
    // How hard it was deflated and a name in UTF-8 are flags it knows.
    for (const flags of [0x8, 0xa, 0xc, 0x808, 0, 0x2, 0x800]) expect([flags, file({ flags })]).toEqual([flags, long]);
    // A password, a patch, strong encryption, a masked directory, and bits that say nothing yet.
    for (const bit of [0x1, 0x10, 0x20, 0x40, 0x1000, 0x2000, 0x4000, 0x8000])
      expect([bit, file({ flags: 0x8 | bit })]).toEqual([bit, null]);
    for (const needed of [10, 20]) expect([needed, file({ needed })]).toEqual([needed, long]);
    for (const needed of [21, 45, 63]) expect([needed, file({ needed })]).toEqual([needed, null]);
    // Extra fields that are read to their end and are not the 64-bit format's are passed over.
    const times = extraField(0x5455, Buffer.from([1, 2, 3, 4, 5]));
    const ids = extraField(0x7875, Buffer.alloc(11));
    expect(file({ extra: Buffer.concat([times, ids]) })).toEqual(long);
    expect(file({ local: { extra: times } })).toEqual(long);
    // The 64-bit format's field, in either record, with nothing or with sizes in it.
    const wide = extraField(0x0001, Buffer.alloc(16));
    const none = Buffer.alloc(0);
    expect(file({ extra: wide })).toBeNull();
    expect(file({ extra: wide, local: { extra: none } })).toBeNull();
    expect(file({ extra: Buffer.concat([times, extraField(0x0001)]), local: { extra: times } })).toBeNull();
    expect(file({ local: { extra: wide } })).toBeNull();
    expect(file({ flags: 0, local: { extra: wide, packed: 0xffffffff, size: 0xffffffff } })).toBeNull();
    // Extra fields that end in the middle of one.
    expect(file({ extra: Buffer.from([0x55, 0x54, 9]), local: { extra: none } })).toBeNull();
    expect(
      file({ extra: Buffer.concat([times, Buffer.from([0x55, 0x54, 9, 0, 1])]), local: { extra: none } }),
    ).toBeNull();
    expect(file({ local: { extra: Buffer.from([0x55]) } })).toBeNull();
  });

  it("refuses an archive with an entry that starts in another file of it", () => {
    const zip = zipOf([
      { name: "report.json", bytes: report },
      { name: "other.json", bytes: long, disk: 1 },
    ]);
    // Asked for or not: the directory is what cannot be read as one archive.
    expect(() => filesOf(zip, ["report.json"], { limit })).toThrow("the archive is split over several files");
    expect(() => filesOf(zip, [], { limit })).toThrow("the archive is split over several files");
  });
});
