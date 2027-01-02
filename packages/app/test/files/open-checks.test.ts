/** What stays closed although its type may be opened (#2542): macros, and formulas in a CSV. */
import { expect, it } from "vitest";
import type { CheckedFile } from "../../src/main/files/copies.js";
import { whyNotOpened } from "../../src/main/files/open-checks.js";
import { pictureSize } from "../../src/main/files/picture-size.js";
import { noisePng } from "./media.js";
import { zip } from "./zip.js";

const DOCX = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const ODT = "application/vnd.oasis.opendocument.text";

const ask = (mediaType: string, bytes: Buffer): Promise<string | undefined> => {
  const file: CheckedFile = {
    size: bytes.length,
    contentHash: "",
    read: (offset, length) => {
      if (offset < 0 || offset + length > bytes.length) throw new RangeError("outside the file");
      return Promise.resolve(bytes.subarray(offset, offset + length));
    },
  };
  return whyNotOpened(mediaType, file);
};

it("opens an office file without macros", async () => {
  await expect(ask(DOCX, zip(["[Content_Types].xml", "word/document.xml"]))).resolves.toBeUndefined();
  await expect(ask(ODT, zip(["mimetype", "content.xml", "META-INF/manifest.xml"]))).resolves.toBeUndefined();
  await expect(ask(DOCX, zip(["word/document.xml"], "a comment"))).resolves.toBeUndefined();
});

it.each([
  "word/vbaProject.bin",
  "word\\VBAPROJECT.BIN",
  "word/vbaData.xml",
  "xl/macrosheets/sheet1.xml",
  "xl/dialogsheets/sheet1.xml",
  "word/activeX/activeX1.xml",
  "Basic/Standard/Module1.xml",
  "Scripts/python/run.py",
  "Dialogs/Standard/Dialog1.xml",
])("does not open an office file with %s", async (part) => {
  await expect(ask(DOCX, zip(["word/document.xml", part]))).resolves.toMatch(/^This file holds macros/);
});

it("does not open an office file whose parts cannot be read", async () => {
  const whole = zip(["word/document.xml", "word/vbaProject.bin"]);
  const fewer = Buffer.from(whole);
  fewer.writeUInt16LE(1, whole.length - 22 + 10);
  const shorter = Buffer.from(whole);
  shorter.writeUInt32LE(10, whole.length - 22 + 12);
  const cases = [
    Buffer.alloc(0),
    Buffer.from("MZ a program"),
    whole.subarray(0, whole.length - 4),
    Buffer.concat([whole, Buffer.from("more")]),
    fewer,
    shorter,
    zip([]),
  ];
  for (const bytes of cases) await expect(ask(DOCX, bytes)).resolves.toMatch(/could not be checked for macros/);
});

it.each([
  ["audio/flac", "664c6143000000"],
  ["audio/aac", "fff15080"],
  ["audio/aac", "41444946"],
  ["video/quicktime", "00000014667479707174"],
  ["video/quicktime", "000000086d6f6f76"],
  ["video/x-matroska", "1a45dfa301"],
  ["image/tiff", "49492a0008"],
  ["image/tiff; x=y", "4d4d002a00"],
  ["image/heic", "000000186674797068656963"],
  ["image/heif", "00000018667479706d696631"],
  ["image/bmp", "424d3600"],
])("opens %s that starts as its type does: %s", async (mediaType, head) => {
  await expect(ask(mediaType, Buffer.from(head, "hex"))).resolves.toBeUndefined();
});

it("does not open a list of addresses, a program or nothing under the name of a recording or a picture", async () => {
  const types = ["audio/flac", "audio/aac", "video/quicktime", "video/x-matroska"];
  for (const mediaType of [...types, "image/tiff", "image/heic", "image/heif", "image/bmp"])
    for (const bytes of ["#EXTM3U\nhttp://a.invalid/x\n", "[playlist]\n", "MZ\x90", ""])
      await expect(ask(mediaType, Buffer.from(bytes)), mediaType).resolves.toMatch(/not what its type says/);
});

it.each([
  "week,orders\n1,20\n2,-3.5\n3,+4 %\n4,-2E5\n",
  '"name";"note"\n"a";"1 = 1, a@b, c+d"\n'.replaceAll(", ", " "),
  "a|b\tc\r\n",
  "a,\u00e9\n",
  "",
])("opens a table without formulas: %j", async (table) => {
  await expect(ask("text/csv", Buffer.from(table))).resolves.toBeUndefined();
});

it.each([
  "=1+1",
  "week,orders\n1,=HYPERLINK(1)",
  'a,"=cmd|1"',
  'a," =1"',
  "a;@SUM(1)",
  "a\t+SUM(1)",
  "a|-1+cmd",
  "a,\uff1dSUM(1)",
  "\ufeff=1",
  "sep=^\na^=1",
])("does not open a table with a formula: %j", async (table) => {
  await expect(ask("text/csv; charset=utf-8", Buffer.from(table))).resolves.toMatch(/formulas/);
});

it("finds a formula beyond the first piece, and refuses a table that is not text", async () => {
  const late = Buffer.from(`${"é,1\n".repeat(300_000)}=1`);
  await expect(ask("text/csv", late)).resolves.toMatch(/formulas/);
  await expect(ask("text/csv", late.subarray(0, late.length - 2))).resolves.toBeUndefined();
  await expect(ask("text/csv", Buffer.from("=1", "utf16le"))).resolves.toMatch(/formulas/);
  await expect(ask("text/csv", Buffer.from([0x61, 0xff, 0xfe]))).resolves.toMatch(/not plain text/);
});

it("measures a picture before it is decoded", () => {
  expect(pictureSize(noisePng(30, 20))).toBe(600);
  // SOI, an APP0 of 4 bytes, a table (C4), then a progressive frame of 40 by 50.
  const jpeg = Buffer.from("ffd8ffe000040000ffc400040000ffffc2000b080028003201", "hex");
  expect(pictureSize(jpeg)).toBe(2000);
  const huge = noisePng(1, 1);
  huge.writeUInt32BE(100_000, 16);
  huge.writeUInt32BE(100_000, 20);
  expect(pictureSize(huge)).toBe(10_000_000_000);
  for (const bytes of ["", "MZ", "ffd8ffda0004", "ffd8ffe0ffff", "ffd8"])
    expect(pictureSize(Buffer.from(bytes, "hex"))).toBeUndefined();
});
