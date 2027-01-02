/**
 * The parts under `files.stat` and `files.read` (#2534): which first bytes a media type is held to,
 * what a file is called, redaction by segments, and the bodies held between two pieces.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { OPAQUE_MEDIA_TYPE } from "@orrery/protocol";
import { protectedNeedles, redactExecutionValue } from "@orrery/store";
import { servedMediaType } from "../src/files/media-type.js";
import { safeFileName } from "../src/files/name.js";
import { PreparedBodies, type Prepared } from "../src/files/prepared-bodies.js";
import { holdsProtected, redactTextBytes } from "../src/files/protected-bytes.js";

const latin = (text: string): Buffer => Buffer.from(text, "latin1");

/** An ISO media file's first box: its size, `ftyp`, the major brand, a version and the others. */
const ftyp = (major: string, ...compatible: string[]): Buffer => {
  const box = latin(`\0\0\0\0ftyp${major}\0\0\0\0${compatible.join("")}`);
  box.writeUInt32BE(box.length, 0);
  return Buffer.concat([box, latin("\0\0\0\x08mdat")]);
};
/** An EBML header, as Matroska and WebM start: `size` is the length of the DocType, in one byte unless given. */
const ebml = (docType: string, size = String.fromCharCode(0x80 | docType.length)): Buffer =>
  latin(`\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82${size}${docType}`);

const HEADS: Record<string, Buffer> = {
  png: latin("\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
  jpeg: latin("\xff\xd8\xff\xe0\0\x10JFIF"),
  gif: latin("GIF89a\x01\0\x01\0"),
  webp: latin("RIFF\x24\0\0\0WEBPVP8 "),
  avif: ftyp("mif1", "miaf", "avif"),
  mp4: ftyp("isom", "avc1"),
  m4a: ftyp("M4A ", "mp42"),
  webm: ebml("webm"),
  ogg: latin("OggS\0\x02"),
  mp3: latin("\xff\xfb\x90\x64"),
  id3: latin("ID3\x04\0\0"),
  wav: latin("RIFF\x24\0\0\0WAVEfmt "),
  pdf: latin("%PDF-1.7\n"),
};

describe("servedMediaType", () => {
  it("passes each displayed type for its own bytes, and no other's", () => {
    const own: Record<string, string[]> = {
      "image/png": ["png"],
      "image/jpeg": ["jpeg"],
      "image/gif": ["gif"],
      "image/webp": ["webp"],
      "image/avif": ["avif"],
      "video/mp4": ["mp4", "m4a"],
      "audio/mp4": ["mp4", "m4a"],
      "video/webm": ["webm"],
      "audio/webm": ["webm"],
      "video/ogg": ["ogg"],
      "audio/ogg": ["ogg"],
      "audio/mpeg": ["mp3", "id3"],
      "audio/wav": ["wav"],
      "application/pdf": ["pdf"],
    };
    for (const [type, matching] of Object.entries(own))
      for (const [what, head] of Object.entries(HEADS))
        expect(servedMediaType(type, head), `${type} for ${what}`).toBe(
          matching.includes(what) ? type : OPAQUE_MEDIA_TYPE,
        );
  });

  it("finds a WebM's name behind a size of any length", () => {
    for (const size of ["\x84", "\x40\x04", "\x01\0\0\0\0\0\0\x04"]) {
      expect(servedMediaType("video/webm", ebml("webm", size))).toBe("video/webm");
      expect(servedMediaType("video/webm", ebml("mkva", size))).toBe(OPAQUE_MEDIA_TYPE);
    }
    expect(servedMediaType("video/webm", ebml("webm", "\0"))).toBe(OPAQUE_MEDIA_TYPE);
  });

  it("does not match a near miss: Matroska, HEIC, AAC, a reserved MPEG rate, or too few bytes", () => {
    for (const [type, head] of [
      ["video/webm", ebml("matroska")],
      ["image/avif", ftyp("heic", "mif1", "heic")],
      ["video/mp4", ftyp("heic", "mif1", "heic")],
      ["audio/mpeg", latin("\xff\xf1\x50\x80")],
      ["audio/mpeg", latin("\xff\xfb\xf0\x64")],
      ["image/png", latin("\x89PN")],
      ["audio/mp4", latin("\0\0\0")],
      ["application/pdf", latin("")],
    ] as const)
      expect(servedMediaType(type, head)).toBe(OPAQUE_MEDIA_TYPE);
  });

  it("answers a displayed type by its usual name, and passes any other on as it was claimed", () => {
    expect(servedMediaType("image/JPG", HEADS.jpeg!)).toBe("image/jpeg");
    expect(servedMediaType("Image/PNG; foo=bar", HEADS.png!)).toBe("image/png");
    expect(servedMediaType("audio/x-wav", HEADS.wav!)).toBe("audio/wav");
    for (const claimed of [
      "text/plain; charset=utf-8",
      "text/plain \t; charset=utf-8",
      "image/svg+xml",
      "application/zip",
      "image/tiff",
    ])
      expect(servedMediaType(claimed, latin("anything"))).toBe(claimed);
    for (const broken of [
      "",
      "png",
      "text/html\r\nx-other: 1",
      "text/html\r\n",
      "text/html\n; charset=utf-8",
      "text/html\u2028",
      "text/ html",
      "constructor",
    ])
      expect(servedMediaType(broken, latin("anything"))).toBe(OPAQUE_MEDIA_TYPE);
  });
});

describe("safeFileName", () => {
  const named = (name: string, mediaType: string, path?: string) =>
    safeFileName({ name, mediaType, path }, (text) => text.replaceAll("hunter2", "[REDACTED]"));

  it("is the artifact's name with an extension its type has, else the one it or its path had", () => {
    expect(named("screenshot", "image/png")).toBe("screenshot.png");
    expect(named("photo.JPEG", "image/jpeg")).toBe("photo.JPEG");
    expect(named("spec.v2", "text/markdown")).toBe("spec.v2.md");
    expect(named("invoice.exe", "application/pdf")).toBe("invoice.exe.pdf");
    expect(named("main.ts", "text/plain")).toBe("main.ts");
    expect(named("notes", "text/plain")).toBe("notes.txt");
    expect(named("archive", OPAQUE_MEDIA_TYPE, "out/archive.tar.gz")).toBe("archive.gz");
    expect(named("blob", OPAQUE_MEDIA_TYPE)).toBe("blob");
    expect(named(".env", OPAQUE_MEDIA_TYPE)).toBe(".env");
  });

  it("has no folder, control character, text direction or meaning on Windows", () => {
    expect(named("../../etc/passwd", OPAQUE_MEDIA_TYPE)).toBe("passwd");
    expect(named("C:\\work\\out\\plan.md", "text/markdown")).toBe("plan.md");
    expect(named("a\u0000b\r\nc\u001b[31m", "text/plain")).toBe("abc[31m.txt");
    expect(named("cod\u202egpj.exe", OPAQUE_MEDIA_TYPE)).toBe("codgpj.exe");
    expect(named('a<b>:"c|?*. ', "text/plain")).toBe("a_b___c___.txt");
    expect(named("..", "image/png", "/w/shot.png")).toBe("shot.png");
    for (const nothing of ["", "/", "...", " . ", "\u0007"]) expect(named(nothing, "image/png")).toBe("file.png");
  });

  it("holds no protected value, also one that only the clean-up puts together", () => {
    expect(named("hunter2", "text/markdown")).toBe("[REDACTED].md");
    expect(named("hun\u0000ter2", "text/markdown")).toBe("[REDACTED].md");
    expect(named("", OPAQUE_MEDIA_TYPE, "/hunter2/x.hunter2")).toBe("x.[REDACTED]");
  });

  it("is at most 200 bytes, keeps its extension and is cut between characters", () => {
    const long = named(`${"é".repeat(300)}.pdf`, "application/pdf");
    expect(Buffer.byteLength(long)).toBe(200);
    expect(long).toBe(`${"é".repeat(98)}.pdf`);
  });
});

describe("redaction by segments", () => {
  const whole = (text: string, secrets: unknown[]) => redactExecutionValue(text, secrets);
  const bySegments = async (text: string, secrets: unknown[], segment: number, max = 1_000_000) =>
    (await redactTextBytes(Buffer.from(text), protectedNeedles(secrets), max, segment))?.toString("utf8");

  it("is what redacting the whole text gives, wherever the segments end", async () => {
    // Values that overlap, start alike or repeat, over characters of one to four bytes.
    const cases: [string, unknown[]][] = [
      ["aaaaaaaaaaaaaaaaaaaaaaa", ["aa", "aaaaa"]],
      ["xabcabcdabcdeabxxabcd", ["abc", "abcde", "cda"]],
      ['1, 42, true, 4242, {"token": "t"}', [{ token: 42 }, true]],
      ["é€😀é€😀😀€é secrét€😀 €😀", ["€😀", "é secrét", "😀😀"]],
      ["no value here", ["absent"]],
      ["", ["x"]],
    ];
    for (const [text, secrets] of cases)
      for (let segment = 1; segment <= Buffer.byteLength(text) + 1; segment++)
        expect(await bySegments(text, secrets, segment), `${text} in ${segment}`).toBe(whole(text, secrets));
  });

  it("agrees with the whole over random text", async () => {
    let seed = 2534;
    const next = (below: number) => (seed = (seed * 1_103_515_245 + 12_345) % 2_147_483_648) % below;
    const word = (length: number) => Array.from({ length }, () => ["a", "b", "é", "😀"][next(4)]!).join("");
    for (let round = 0; round < 300; round++) {
      const text = word(next(80));
      const secrets = Array.from({ length: 1 + next(3) }, () => word(1 + next(5)));
      expect(await bySegments(text, secrets, 1 + next(20))).toBe(whole(text, secrets));
    }
  });

  it("gives the bytes themselves when there is nothing to replace, and nothing past the limit", async () => {
    const text = Buffer.from("plain text");
    expect(await redactTextBytes(text, ["absent"], 100, 4)).toBe(text);
    expect(await bySegments("aaaa", ["a"], 2, 40)).toBe("[REDACTED]".repeat(4));
    expect(await bySegments("aaaa", ["a"], 2, 39)).toBeUndefined();
  });

  it("finds a value's UTF-8 bytes in any file, and not its encoded forms", async () => {
    const around = (value: Buffer) => Buffer.concat([latin("\x89\xff\0"), value, latin("\xfe")]);
    expect(await holdsProtected(around(Buffer.from("clé-9")), ["other", "clé-9"])).toBe(true);
    expect(await holdsProtected(around(Buffer.from("clé-9", "utf16le")), ["clé-9"])).toBe(false);
    expect(await holdsProtected(around(Buffer.from(Buffer.from("clé-9").toString("base64"))), ["clé-9"])).toBe(false);
  });

  it("looks for a value with half of a surrogate pair, as the bytes it is written with", async () => {
    // Node's own search for such a string ends the process.
    const half = "value-\ud83d";
    expect(await holdsProtected(Buffer.from(`a ${half} b`), [half])).toBe(true);
    expect(await holdsProtected(Buffer.from("value-"), [half])).toBe(false);
  });
});

describe("the bodies held between two pieces", () => {
  afterEach(() => vi.useRealTimers());
  const body = (size: number): Prepared => ({ bytes: Buffer.alloc(size), contentHash: "", mediaType: "" });
  const making = (size: number) => vi.fn(async () => body(size));

  it("are found only under the revision they were prepared from, and an older one is let go", async () => {
    const bodies = new PreparedBodies(100);
    const first = making(60);
    const one = await bodies.get("a", "1", first);
    expect(await bodies.get("a", "1", first)).toBe(one);
    expect(first).toHaveBeenCalledTimes(1);
    const second = making(50);
    expect(await bodies.get("a", "2", second)).not.toBe(one);
    expect(bodies.heldBytes).toBe(50);
    await bodies.get("a", "1", first);
    expect(first).toHaveBeenCalledTimes(2);
  });

  it("are never more than the limit: the least recently used goes first, and a larger one is not held", async () => {
    const bodies = new PreparedBodies(100);
    const make = { a: making(40), b: making(40), c: making(40), big: making(101) };
    const get = (key: keyof typeof make) => bodies.get(key, "1", make[key]);
    await get("a");
    await get("b");
    await get("a");
    await get("c");
    expect(bodies.heldBytes).toBe(80);
    await get("a");
    expect(make.a).toHaveBeenCalledTimes(1);
    await get("b");
    expect(make.b).toHaveBeenCalledTimes(2);
    await get("big");
    expect(bodies.heldBytes).toBe(80);
  });

  it("are prepared one at a time and once for calls that come together; a failure holds up nobody", async () => {
    const bodies = new PreparedBodies(100);
    let running = 0;
    let most = 0;
    const slow = (size: number) =>
      vi.fn(async () => {
        most = Math.max(most, ++running);
        await new Promise((resolve) => setImmediate(resolve));
        running--;
        return body(size);
      });
    const [a, b] = [slow(10), slow(10)];
    const failing = bodies.get("x", "1", () => Promise.reject(new Error("unreadable")));
    const all = Promise.all([bodies.get("a", "1", a), bodies.get("a", "1", a), bodies.get("b", "1", b)]);
    await expect(failing).rejects.toThrow("unreadable");
    await all;
    expect(most).toBe(1);
    expect(a).toHaveBeenCalledTimes(1);
  });

  it("go once nobody has asked for a while", async () => {
    vi.useFakeTimers();
    const bodies = new PreparedBodies(100, 1_000);
    await bodies.get("a", "1", making(10));
    vi.advanceTimersByTime(900);
    await bodies.get("a", "1", making(10));
    vi.advanceTimersByTime(900);
    expect(bodies.heldBytes).toBe(10);
    vi.advanceTimersByTime(100);
    expect(bodies.heldBytes).toBe(0);
  });
});
