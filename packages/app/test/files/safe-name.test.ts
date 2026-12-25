/**
 * What a remote file may be called here (#2542). One set of rules for every platform, so these run
 * the same on each; the last test makes the files, on whichever system runs it.
 */
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";
import { openedExtension } from "../../src/file-types.js";
import { MAX_NAME_BYTES, numbered, safeName } from "../../src/main/files/safe-name.js";

const RLO = "\u202e";
const HOSTILE: readonly (readonly [name: string, extension: string | undefined, safe: string])[] = [
  // Devices, whatever follows the name.
  ["CON", undefined, "_CON"],
  ["nul.png", "png", "_nul.png"],
  ["aux.tar.gz", undefined, "_aux.tar.gz"],
  ["COM1 .txt", "txt", "_COM1.txt"],
  ["lpt¹.txt", "txt", "_lpt¹.txt"],
  ["CONOUT$", undefined, "_CONOUT$"],
  ["desktop.ini", undefined, "_desktop.ini"],
  ["console.log", "log", "console.log"],
  // Places.
  ["..", undefined, "file"],
  [".", undefined, "file"],
  ["", "png", "file.png"],
  ["../../.ssh/authorized_keys", undefined, "authorized_keys"],
  ["..\\..\\start menu\\run.png", "png", "run.png"],
  ["/etc/passwd", undefined, "passwd"],
  ["C:\\Windows\\notes.txt", "txt", "notes.txt"],
  ["C:notes.txt", "txt", "C_notes.txt"],
  ["notes.txt:hidden", undefined, "notes.txt_hidden"],
  ["a/b/", undefined, "b"],
  // What a name ends and starts with.
  ["plot.png. . .", "png", "plot.png"],
  ["plot.png ", "png", "plot.png"],
  ["plot. .png", "png", "plot.png"],
  [".bashrc", undefined, "_bashrc"],
  ["....png", "png", "_png.png"],
  // Direction marks and control characters: this one reads "annexe.png" and is a program.
  [`ann${RLO}gnp.exe`, undefined, "anngnp.exe"],
  ["\u200fplot\u2066.png\u2069", "png", "plot.png"],
  ["plot\u0000.png\n", "png", "plot.png"],
  ["plo\u200bt\ufeff.png", "png", "plot.png"],
  ["what?<is>|this*.png", "png", "what__is__this_.png"],
  // The ending is the type's, added when the name has another one.
  ["photo.exe", "png", "photo.exe.png"],
  ["photo.PNG", "png", "photo.PNG"],
  ["photo", "png", "photo.png"],
  // Names people do give files.
  ["Ergebnis für Q3 (final).png", "png", "Ergebnis für Q3 (final).png"],
  ["売上 2026.csv", "csv", "売上 2026.csv"],
];

it.each(HOSTILE)("%j ending in %s is saved as %j", (name, extension, safe) => {
  expect(safeName(name, extension)).toBe(safe);
});

it("cuts a name of 300 characters between characters, and keeps its ending", () => {
  for (const character of ["a", "é", "語", "👩"]) {
    const name = safeName(`${character.repeat(300)}.png`, "png");
    expect(Buffer.byteLength(name)).toBeLessThanOrEqual(MAX_NAME_BYTES);
    expect(Buffer.byteLength(name)).toBeGreaterThan(MAX_NAME_BYTES - 8);
    expect(name).toMatch(new RegExp(`^(?:${character})+\\.png$`, "u"));
  }
  expect(Buffer.byteLength(safeName("x".repeat(300)))).toBeLessThanOrEqual(MAX_NAME_BYTES);
  expect(safeName(`a.${"b".repeat(300)}`, "png")).toMatch(/^a\.b+\.png$/);
  // The cut does not leave a dot or a space at the end of the stem.
  expect(safeName(`${"a".repeat(10)}${". ".repeat(200)}b.png`, "png")).toBe("aaaaaaaaaa.png");
});

it("counts inside the name, before its ending", () => {
  expect([0, 1, 12].map((count) => numbered("plot.png", count))).toEqual(["plot.png", "plot (1).png", "plot (12).png"]);
  expect(numbered("README", 1)).toBe("README (1)");
});

it("makes files of these names on this system, each in the folder it was meant for", () => {
  const folder = mkdtempSync(join(tmpdir(), "orrery-names-"));
  try {
    const names = [
      ...HOSTILE.map(([name, extension]) => [name, extension] as const),
      ["語".repeat(300), "png"] as const,
    ];
    for (const [index, [name, extension]] of names.entries()) {
      const safe = numbered(safeName(name, extension), index);
      writeFileSync(join(folder, safe), String(index), { flag: "wx" });
      expect(readdirSync(folder)).toContain(safe);
      expect(readFileSync(join(folder, safe), "utf8")).toBe(String(index));
    }
    expect(readdirSync(folder)).toHaveLength(names.length);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

it("opens a file by its type and its name together", () => {
  const openable: [string, string, string][] = [
    ["image/png", "plot.png", "png"],
    ["image/jpeg", "photo.JPEG", "jpeg"],
    ["image/png", "plot", "png"],
    ["text/plain; charset=utf-8", "notes.log", "log"],
    ["text/csv", "orders.csv", "csv"],
    ["application/pdf", "report.pdf", "pdf"],
    ["application/vnd.oasis.opendocument.text", "report.odt", "odt"],
  ];
  for (const [type, name, extension] of openable) expect(openedExtension(type, name), name).toBe(extension);
  const refused: [string, string][] = [
    // A program that says it is a picture, a picture's name on a program, and types that run.
    ["image/png", "photo.exe"],
    ["image/png", "photo.png.lnk"],
    ["application/octet-stream", "photo.png"],
    ["application/x-msdownload", "photo.png"],
    ["text/plain", "run.bat"],
    ["text/plain", "run.csv"],
    ["text/x-shellscript", "run.sh"],
    ["image/svg+xml", "drawing.svg"],
    ["text/html", "page.html"],
    ["application/zip", "all.zip"],
    ["audio/x-mpegurl", "list.m3u"],
    ["application/vnd.ms-word.document.macroenabled.12", "report.docm"],
    ["application/vnd.openxmlformats-officedocument.wordprocessingml.document", "report.docm"],
    ["application/msword", "report.doc"],
    ["constructor", "constructor"],
  ];
  for (const [type, name] of refused) expect(openedExtension(type, name), `${type} ${name}`).toBeUndefined();
});
