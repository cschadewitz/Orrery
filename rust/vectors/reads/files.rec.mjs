// The parts under `files.stat` and `files.read` (#2534): the media type a file is sent with, its name, and
// what a run's protected values do to its bytes.
import { MEDIA_HEAD_BYTES, mediaTypeEssence, servedMediaType } from "../../../packages/daemon/src/files/media-type.js";
import { mediaTypeOfName, safeFileName } from "../../../packages/daemon/src/files/name.js";
import { holdsProtected, redactTextBytes } from "../../../packages/daemon/src/files/protected-bytes.js";
import { protectedNeedles, redactExecutionValue } from "@orrery/store";

const latin = (text) => Buffer.from(text, "latin1");
const pick = (random, list) => list[Math.floor(random() * list.length)];
const some = (random, most, make) => Array.from({ length: Math.floor(random() * (most + 1)) }, make);

const ftyp = (size, major, ...compatible) => {
  const box = latin(`\0\0\0\0ftyp${major}\0\0\0\0${compatible.join("")}`);
  box.writeUInt32BE(size ?? box.length, 0);
  return Buffer.concat([box, latin("\0\0\0\x08mdat")]);
};
const ebml = (size, docType) => latin(`\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82${size}${docType}`);
const HEADS = [
  latin(""),
  latin("\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
  latin("\x89PNG\r\n\x1a"),
  latin("\xff\xd8\xff\xe0\0\x10JFIF"),
  latin("GIF87a"),
  latin("GIF89a\x01\0\x01\0"),
  latin("RIFF\x24\0\0\0WEBPVP8 "),
  latin("RIFF\x24\0\0\0WAVEfmt "),
  latin("RIFF\x24\0\0\0WAV"),
  ftyp(undefined, "mif1", "miaf", "avif"),
  ftyp(undefined, "avis"),
  ftyp(20, "mif1", "miaf", "avif"),
  ftyp(0xffffffff, "mif1", "miaf", "avif"),
  ftyp(0, "isom", "avc1"),
  ftyp(undefined, "heic", "mif1", "iso6"),
  ftyp(23, "heic", "mif1", "iso6"),
  ...[
    "isom",
    "iso_",
    "iso ",
    "mp42",
    "mp4-",
    "avc1",
    "dash",
    "MSNV",
    "M4A ",
    "M4AB",
    "M4B ",
    "M4P ",
    "M4V ",
    "M4X ",
  ].map((brand) => ftyp(undefined, brand)),
  latin("\0\0\0\x0fftypisom\0\0\0"),
  ...["\x84", "\x40\x04", "\x20\0\x04", "\x01\0\0\0\0\0\0\x04", "\0", "\0\0\0\0\0\0\0\0\x04"].flatMap((size) => [
    ebml(size, "webm"),
    ebml(size, "mkva"),
  ]),
  latin("\x1a\x45\xdf\xa3\x42\x82"),
  latin("\x1a\x45\xdf\xa3webm"),
  latin("OggS\0\x02"),
  latin("ID3"),
  latin("\xff\xfb\x90"),
  ...[
    "\xfb\x90",
    "\xfa\x90",
    "\xf3\x90",
    "\xeb\x90",
    "\xe3\x90",
    "\xf1\x50",
    "\xfd\x90",
    "\xfb\xf0",
    "\xfb\x9c",
    "\x7b\x90",
  ].map((rest) => latin(`\xff${rest}\x64`)),
  latin("%PDF-1.7\n"),
  latin(" %PDF-1.7\n"),
  latin("<svg xmlns='http://www.w3.org/2000/svg'/>"),
];
const TYPES = [
  ...["image/png", "image/jpeg", "image/gif", "image/webp", "image/avif", "video/mp4", "audio/mp4", "video/webm"],
  ...["audio/webm", "video/ogg", "audio/ogg", "application/ogg", "audio/mpeg", "audio/wav", "application/pdf"],
];
const CLAIMS = [
  ...[
    "image/jpg",
    "audio/mp3",
    "audio/x-m4a",
    "audio/wave",
    "audio/x-wav",
    "Image/PNG; foo=bar",
    " image/png ",
    "IMAGE/JPG;",
  ],
  ...["text/plain; charset=utf-8", "text/plain ;charset=utf-8", "text/plain;", "text/plain ", "text/plain; é"],
  ...["image/svg+xml", "application/zip", "application/vnd.api+json", "Text/HTML", "x/y;a;b", "a!#$&^_.+-/b!#$&^_.+-"],
  ...["", "png", "/", "a/", "/b", "a/b/c", "text/ html", "text /html", " text/html", "text/html\r\nx-other: 1"],
  ...["constructor", "__proto__", "toString/x", "text/html;\ttab", "text/ht*ml", "tëxt/html", "text/html\u00a0;x"],
  ...["text/html\r\n", "text/html\n; x=1", "text/html \t", "text/html\u2028"],
];
const PIECES = [
  ...["a", "B", "é", "😀", ".", "..", " ", "/", "\\", ":", "?", "*", "<", '"', "|", "\0", "\n", "\u007f", "\u0085"],
  ...["\u202e", "\u200f", "\u061c", "\u2066", "\u2028", "\u200b", "\u200d", "\ufeff", "\u00a0", "\ud83d", "\udc00"],
  ...[
    "hunter2",
    "hun",
    "ter2",
    ".png",
    ".PDF",
    ".tar.gz",
    ".md",
    ".a1234567890123456",
    ".a123456789012345",
    ".é",
    "report",
  ],
];
const NAMED_AS = [
  ...[...TYPES, "image/svg+xml", "application/zip", "application/json", "application/x-ndjson", "application/yaml"],
  ...["application/x-yaml", "application/xml", "text/xml", "text/markdown", "text/html", "text/csv", "text/plain"],
  ...["Text/Plain; charset=utf-8", "TEXT/CSV", "application/octet-stream", "application/octet-stream", "constructor"],
];
const secrets = ["hunter2"];

export default {
  media: {
    run: ({ declared, head }) => servedMediaType(declared, Buffer.from(head, "base64").subarray(0, MEDIA_HEAD_BYTES)),
    *cases({ random }) {
      const every = (declared, head) => ({ input: { declared, head: head.toString("base64") } });
      for (const declared of TYPES) for (const head of HEADS) yield every(declared, head);
      for (const declared of CLAIMS) for (const head of [HEADS[1], HEADS[3], HEADS[7]]) yield every(declared, head);
      // A head with one byte changed or its end cut off.
      for (let i = 0; i < 300; i++) {
        const head = Buffer.from(pick(random, HEADS));
        if (head.length > 0) head[Math.floor(random() * Math.min(head.length, 20))] = Math.floor(random() * 256);
        yield every(pick(random, TYPES), head.subarray(0, random() < 0.3 ? Math.floor(random() * 24) : undefined));
      }
    },
  },
  essence: { run: mediaTypeEssence, cases: CLAIMS.map((input) => ({ input })) },
  names: {
    run: ({ name, path, mediaType }) =>
      safeFileName({ name, path, mediaType }, (text) => redactExecutionValue(text, secrets)),
    *cases({ random }) {
      for (const [name, mediaType, path] of [
        ["photo.JPEG", "image/jpeg"],
        ["archive", "application/octet-stream", "out/archive.tar.gz"],
        [".env", "application/octet-stream"],
        [".png", "image/png"],
        ["", "image/png"],
        ["..", "image/png", "/w/shot.png"],
        [`${"é".repeat(300)}.pdf`, "application/pdf"],
        [`${"😀".repeat(60)}.gz`, "application/octet-stream"],
        ["x".repeat(200), "application/octet-stream"],
        ["x".repeat(201), "application/octet-stream"],
        [`${"x".repeat(98)}${"é".repeat(60)}`, "text/plain"],
      ])
        yield { input: { name, mediaType, ...(path !== undefined && { path }) } };
      const word = () => some(random, 6, () => pick(random, PIECES)).join("");
      for (let i = 0; i < 700; i++) {
        const path = random() < 0.5 ? word() : undefined;
        yield { input: { name: word(), mediaType: pick(random, NAMED_AS), ...(path !== undefined && { path }) } };
      }
    },
  },
  /** What a name in a workspace says a file is (#2539), where nobody recorded a type. */
  "of-name": {
    run: (name) => mediaTypeOfName(name) ?? null,
    *cases({ random }) {
      const ends = [
        "png",
        "jpg",
        "jfif",
        "svg",
        "m4v",
        "mp4",
        "weba",
        "webm",
        "ogg",
        "opus",
        "ogx",
        "wav",
        "pdf",
        "zip",
      ];
      ends.push(
        "json",
        "jsonl",
        "yml",
        "xml",
        "md",
        "markdown",
        "htm",
        "html",
        "csv",
        "txt",
        "log",
        "ts",
        "gz",
        "JsoN",
      );
      for (const end of ends) for (const start of ["a.", "."]) yield { input: `${start}${end}` };
      for (const before of ["\n", "\r", "\u2028", "\u0085", "\ud83d", "/", " ", ".", "é"])
        yield { input: `${before}.md` };
      for (let i = 0; i < 200; i++) yield { input: some(random, 5, () => pick(random, PIECES)).join("") };
    },
  },
  /** Text, whole, and by the segments that the daemon goes over it with. */
  redacted: {
    run: async ({ text, secrets, max }) => {
      const needles = protectedNeedles(secrets).filter((needle) => needle !== "");
      const bytes = Buffer.from(text);
      const safe = await redactTextBytes(bytes, needles, max);
      const answer = safe && { text: safe.toString("utf8"), same: safe === bytes };
      const pieces = await redactTextBytes(bytes, needles, max, 7);
      if (pieces?.toString("utf8") !== answer?.text) throw new Error("the segments change the answer");
      return answer ?? null;
    },
    *cases({ random }) {
      const word = (least, most) =>
        Array.from({ length: least + Math.floor(random() * (most - least + 1)) }, () =>
          pick(random, "ab1é€😀".match(/./gu)),
        ).join("");
      for (const [text, secrets] of [
        ["aaaaaaaaaaaaaaaaaaaaaaa", ["aa", "aaaaa"]],
        ["xabcabcdabcdeabxxabcd", ["abc", "abcde", "cda"]],
        ['1, 42, true, 4242, {"token": "t"}', [{ token: 42 }, true]],
        ["\ufeffhidden [REDACTED]", ["[REDACTED]"]],
        ["", ["x"]],
        ["nothing", []],
        ["an empty key", [{ "": "key" }]],
      ])
        yield { input: { text, secrets, max: 1000 } };
      for (let i = 0; i < 400; i++) {
        const secrets = some(random, 4, () => (random() < 0.1 ? { [word(0, 2)]: [1, null, word(1, 3)] } : word(1, 5)));
        yield { input: { text: word(0, 60), secrets, max: pick(random, [1000, 1000, 60, 100]) } };
      }
    },
  },
  held: {
    run: ({ bytes, needles }) => holdsProtected(Buffer.from(bytes, "base64"), needles),
    *cases({ random }) {
      for (let i = 0; i < 200; i++) {
        const needles = some(random, 3, () => pick(random, ["clé-9", "9", "é", "\xff", "\ufffd", "😀", "\ud83d"]));
        const parts = some(random, 5, () =>
          pick(random, [
            latin("\x89\xff\0"),
            Buffer.from("clé-9"),
            Buffer.from("clé-9", "utf16le"),
            latin("cl\xe9-9"),
            Buffer.from("\ufffd"),
            Buffer.from("😀").subarray(1),
          ]),
        );
        yield { input: { bytes: Buffer.concat(parts).toString("base64"), needles } };
      }
    },
  },
};
