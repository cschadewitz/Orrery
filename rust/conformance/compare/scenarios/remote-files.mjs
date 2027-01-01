/**
 * A run's files in pieces, as a client on another machine reads them (`files.stat` and `files.read`, flag
 * `remote-files`): those an agent made, and many more that are put into the store beside the daemon, with every
 * type, name and content that is treated in a way of its own. Then who may read them, what a protected value does
 * to them, and what is answered once a file changed or went away between two pieces.
 *
 * `ORRERY_COMPARE_SEED=<n>` makes up other files, `FILES=<n>` more of them.
 */
import { createHash } from "node:crypto";
import {
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  truncateSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chance } from "../chance.mjs";
import { storedLog, storesOf } from "../stores.mjs";

export const about = "a run's files in pieces: what is sent, under which name and type, to whom, and what is withheld";
export const env = { ORRERY_INCUBATING: "remote-files" };

const AGENT = fileURLToPath(new URL("../asking-agent.mjs", import.meta.url));
const COUNT = Number(process.env.FILES ?? 60);
const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const MIB = 1_048_576;
/** `FILE_MAX_BYTES`. */
const MOST = 256 * MIB;

const PHRASE = "sëcret-hunter2-value";
const bytes = (...parts) => Buffer.concat(parts.map((part) => (typeof part === "number" ? Buffer.of(part) : part)));
const latin = (text) => Buffer.from(text, "latin1");
const PNG = latin("\x89PNG\r\n\x1a\n");
const PICTURE = bytes(PNG, Buffer.alloc(4_000, "\x00\xffpixels"));

const sha256 = (body) => createHash("sha256").update(body).digest("hex");
/** A hash in pairs: as one word it would be taken for one that is new on each run, and only be paired. */
const spelled = (hash) => hash.replace(/..(?=.)/g, "$&:");
/** Bytes as they can be compared and read: all of them count, by their hash. */
function described(base64) {
  const body = Buffer.from(base64, "base64");
  const [start, end] = [body.subarray(0, 40), body.subarray(-20)].map((part) =>
    JSON.stringify(part.toString("latin1")),
  );
  return { size: body.length, plain: body.toString("base64") === base64, sha256: spelled(sha256(body)), start, end };
}
const legible = (value) =>
  JSON.parse(
    JSON.stringify(value, (key, inner) => {
      if (typeof inner !== "string") return inner;
      if (key === "contentHash" && /^[0-9a-f]{64}$/.test(inner)) return spelled(inner);
      return key === "data" ? described(inner) : inner;
    }),
  );

// ------------------------------------------------------------------ what an agent makes

const text = (said) => Buffer.from(said);
/** Each play is a run whose agent delivers these files. */
const PLAYS = {
  draws: {
    "shot.png": PICTURE,
    "sound.mp3": bytes(latin("ID3\x04\x00"), Buffer.alloc(300, 7)),
    "letters.txt": latin("caf\xe9\r\n"),
    "notes.md": text(`# Notes\n\nThe phrase is ${PHRASE}, she said: ${PHRASE}!\n`),
    "data.json": text(`{"phrase":"${PHRASE}","n":1}\n`),
    "empty.csv": text(""),
  },
  // A picture that holds the phrase, one that is text, and one that nobody drew.
  spills: { "spill.png": bytes(PICTURE, text(PHRASE)) },
  lies: { "lie.png": text("<script>alert(1)</script>") },
  forgets: { "lost.png": undefined },
};
const TYPE_OF = { json: "application/json", csv: "text/csv" };

const workflowOf = (play, files) => ({
  id: play,
  name: `Files ${play}`,
  version: "1",
  inputSchema: { fields: { phrase: { type: "string", required: true, sensitive: true } } },
  start: "start",
  nodes: {
    start: { type: "start" },
    make: {
      type: "agent",
      agent: { id: "maker" },
      prompt: `Please play ${play}`,
      completion: { maxFollowUps: 0, maxAttempts: 1 },
      produces: files.map((file) => {
        const [name, extension] = file.split(".");
        return { kind: "generic", name, path: `out/${file}`, mediaType: TYPE_OF[extension] };
      }),
    },
    ask: { type: "gate", question: "Good?", options: [{ id: "approve", label: "Yes" }] },
    end: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "make" },
    { from: "make", to: "ask" },
    { from: "ask", to: "end" },
  ],
});

export function prepare(workspace) {
  const inside = (path) => join(workspace, path);
  const plays = {};
  for (const [name, files] of Object.entries(PLAYS)) {
    plays[name] = Object.entries(files).flatMap(([deliver, body]) =>
      body ? [{ deliver, base64: body.toString("base64") }] : [],
    );
    writeFileSync(inside(`${name}.yaml`), JSON.stringify(workflowOf(name, Object.keys(files)), undefined, 2));
  }
  writeFileSync(inside("plays.json"), JSON.stringify(plays, undefined, 2));
  const maker = {
    id: "maker",
    name: "Makes files",
    type: "acp",
    command: process.execPath,
    args: [AGENT, inside("plays.json")],
    hostId: "local",
    permissions: { default: "allow" },
  };
  const config = inside("orrery.config.yaml");
  const workflows = Object.keys(PLAYS).map((name) => `  - ${inside(`${name}.yaml`)}\n`);
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(maker)}\n`)
      .replace(/^workflows:\n/m, `workflows:\n${workflows.join("")}`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n"),
  );
}

// ------------------------------------------------------------------ what is put into the store

/** The first box of an ISO media file. */
function ftyp(size, ...brands) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(size);
  return bytes(length, latin(`ftyp${brands[0]}\x00\x00\x02\x00${brands.slice(1).join("")}`), Buffer.alloc(24));
}
/** An EBML header, with its DocType behind `more` and the type's size in as many bytes as `size` has. */
const ebml = (type, size = [0x80 | type.length], more = []) =>
  bytes(Buffer.from([0x1a, 0x45, 0xdf, 0xa3, 0x9f, ...more, 0x42, 0x82, ...size]), latin(type), Buffer.alloc(8));

/** How files begin: as each type's do, nearly so, and in a way that is another's. */
const HEADS = {
  png: PICTURE.subarray(0, 60),
  "short png": PNG.subarray(0, 7),
  jpeg: latin("\xff\xd8\xff\xe0\x00\x10JFIF"),
  gif: latin("GIF89a\x01\x00"),
  "old gif": latin("GIF87a"),
  webp: latin("RIFF\x10\x00\x00\x00WEBPVP8 "),
  wav: latin("RIFF\x10\x00\x00\x00WAVEfmt "),
  avif: ftyp(24, "avif", "mif1"),
  "avif in the second place": ftyp(24, "mif1", "avis"),
  heic: ftyp(24, "heic", "mif1"),
  mp4: ftyp(24, "isom", "mp42"),
  "mp4 past its box": ftyp(16, "qt  ", "mp42"),
  "mp4 in the last place": ftyp(28, "qt  ", "abcd", "iso5"),
  "box without an end": ftyp(0xffff_ffff, "qt  ", "M4A "),
  "box without a size": ftyp(0, "qt  ", "M4A "),
  "short box": latin("\x00\x00\x00\x0fftypisom\x00\x00\x00"),
  webm: ebml("webm"),
  "webm with a long size": ebml("webm", [0x01, 0, 0, 0, 0, 0, 0, 0x04]),
  "webm with no size": ebml("webm", [0x00]),
  "webm far away": ebml("webm", undefined, Array(4_000).fill(0xec)),
  "webm too far away": ebml("webm", undefined, Array(4_090).fill(0xec)),
  matroska: ebml("matroska"),
  "webm without its type": bytes(Buffer.from([0x1a, 0x45, 0xdf, 0xa3]), latin("webm")),
  ogg: latin("OggS\x00\x02"),
  "tagged mp3": latin("ID3\x04"),
  mp3: bytes(0xff, 0xfb, 0x90, 0x64),
  "mp3 of version 2.5": bytes(0xff, 0xe3, 0x18, 0xc4),
  aac: bytes(0xff, 0xf1, 0x50, 0x80),
  "mp3 of no version": bytes(0xff, 0xeb, 0x90, 0x64),
  "mp3 of no rate": bytes(0xff, 0xfb, 0xf0, 0x64),
  "mp3 of no frequency": bytes(0xff, 0xfb, 0x9c, 0x64),
  "short mp3": bytes(0xff, 0xfb, 0x90),
  pdf: latin("%PDF-1.7\n"),
  svg: Buffer.from("<svg xmlns='http://www.w3.org/2000/svg'/>"),
  nothing: Buffer.alloc(0),
};
/** The types a client shows, by every spelling. */
const SHOWN = [
  ...["image/png", "image/jpeg", "image/gif", "image/webp", "image/avif", "video/mp4", "audio/mp4", "video/webm"],
  ...["audio/webm", "video/ogg", "audio/ogg", "application/ogg", "audio/mpeg", "audio/wav", "application/pdf"],
];
const SPELLED = [
  ...[
    "image/jpg",
    "audio/mp3",
    "audio/x-m4a",
    "audio/wave",
    "audio/x-wav",
    "IMAGE/PNG",
    " image/png ",
    "Image/JPG; q=1",
  ],
  ...[
    "image/png;",
    "image/png;image/gif",
    "image/png,text/html",
    "image /png",
    "image/png\r\nx-other: 1",
    "image/png\t",
  ],
];
/** Types that are passed on, and what is no type at all. */
const CLAIMED = [
  ...[
    "image/svg+xml",
    "text/plain",
    "text/plain; charset=utf-8",
    "text/plain ;charset=utf-8",
    "text/plain;\tcharset=x",
  ],
  ...["text/html", "TEXT/Markdown", "text/csv;header=present", "text/xml", "application/xml", "application/json"],
  ...["application/zip", "application/yaml", "application/x-yaml", "application/x-ndjson", "application/octet-stream"],
  ...["", " ", "markdown", "text", "/", "a/", "/b", "a/b", "a/b/c", "a/b;é", "é/b", "a/b; x=\u202e", "a/b\n", "a/b;\n"],
  ...["constructor", "__proto__", "toString/x", "hasOwnProperty", "!#$&^.+-/x_9", "a b/c", "a/b c", "text/plain,a/b"],
];

/** Names, and the paths beside them. */
const NAMES = [
  ["shot", "/work/out/shot.png"],
  ["shot.PNG", undefined],
  ["shot.jpeg", undefined],
  ["shot.jpg.exe", "/work/shot.jpg"],
  ["", "/work/out/chart.svg"],
  ["", "/work/out/"],
  ["", undefined],
  [" . ", undefined],
  ["...", "..."],
  [".", "/a/.."],
  ["..", undefined],
  ["../../etc/passwd", undefined],
  ["C:\\Users\\casual\\notes.md", undefined],
  ["a/b\\c/", "x/y.z"],
  [".profile", undefined],
  [".profile.", undefined],
  ["report.", "report.docx"],
  ["report. . .", undefined],
  ["  spaced  out  ", undefined],
  ["archive.tar.gz", undefined],
  ["name.with-dash", "/a/b.c-d"],
  ["name.toolongextension17", "a.sixteencharacter"],
  ['a<b>c:d"e|f?g*h', undefined],
  ["con", undefined],
  ["photo\u202egpj.exe", undefined],
  ["\u200e\u200f\u061c\u2066ltr\u2069.txt", undefined],
  ["zero\u200bwidth\u200djoin\ufeff.txt", undefined],
  ["line\nbreak\u2028and\u2029more\u0085\u0000\u007f\u009f.txt", undefined],
  ["nb\u00a0space\u3000wide ", undefined],
  ["\u3000 lead", undefined],
  ["\ufefflead", undefined],
  ["e\u0301clair \u00e9 \ud83d\ude00.txt", undefined],
  ["日本語のとても長い名前", "/w/日本語.txt"],
  ["long-".repeat(60), undefined],
  [`${"long-".repeat(60)}.png`, undefined],
  ["\u00e9".repeat(150), undefined],
  [`x${"\ud83d\ude00".repeat(60)}.jpg`, undefined],
  [`${"\u6f22".repeat(65)}.jpeg`, undefined],
  ["name", `/w/${"deep/".repeat(80)}end.tex`],
];
const NAMED_AS = ["image/png", "text/plain", "text/markdown", "application/x-tex", "audio/webm", "a/b"];

// ------------------------------------------------------------------ what the scenario does

export async function session({ start, cli, workspace, record }) {
  const store = join(workspace, ".orrery");
  const { artifacts, execution } = storesOf(workspace);
  const blob = (hash) => join(store, "artifacts/blobs", hash);
  let count = 0;
  /** What `more` says of a file goes into its record as it is, whatever its body. Resolves with the file's id. */
  const put = async (runId, name, body, more = {}) => {
    const id = `file-${++count}`;
    const artifact = {
      id,
      kind: "generic",
      name,
      mediaType: "text/plain",
      contentHash: sha256(body),
      size: Buffer.byteLength(body),
      version: 1,
      producedBy: { runId },
      parents: [],
      data: {},
      createdAt: "2026-01-01T00:00:00.000Z",
      ...more,
    };
    await artifacts.put(artifact, body);
    return id;
  };

  const issue = async (name, principal, ...options) => {
    const { token, credential } = JSON.parse(await cli(["auth", "issue", principal, ...options, "--json"]));
    return { name, token, id: credential.id };
  };
  const only = (...permissions) => permissions.flatMap((permission) => ["--permission", permission]);
  const client = (...options) => ["--preset", "client", ...options];
  const alice = await issue("alice", "alice", ...client());
  const bob = await issue("bob", "bob", ...client());
  const others = [
    await issue("alice's reader", "alice", ...client(...only("artifacts.read"))),
    await issue("alice without files", "alice", ...client(...only("runs.read"))),
    await issue("a viewer", "watcher", "--preset", "viewer"),
    await issue("a warden", "warden", ...client("--runs-scope", "all")),
    await issue("one of another workflow", "alice", ...client("--workflow-scope", "lies")),
    await issue("an operator", "olga", "--preset", "operator"),
    await issue("a second owner", "second-owner", "--preset", "owner"),
  ];

  let daemon = await start();
  const owner = { name: "the owner", token: daemon.token };
  const nobody = { name: "nobody" };
  const everyone = [owner, alice, bob, ...others, { name: "a stranger", token: "none" }, nobody];

  /** Call, and record the answer so that hashes and bytes count. `named` says what `params` are. */
  const ask = async (someone, method, params, named = JSON.stringify(params)) => {
    const { status, headers, body } = await daemon.exchange({
      headers: {
        "content-type": "application/json",
        ...(someone.token && { authorization: `Bearer ${someone.token}` }),
      },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    record(`${method} ${named} as ${someone.name}`, legible({ status, headers, body }));
    return body ?? {};
  };
  const ref = (artifactId) => ({ kind: "artifact", artifactId });
  const stat = async (id, someone = owner, named = id) =>
    (await ask(someone, "files.stat", { ref: ref(id) }, named)).result?.file;
  const piece = (file, offset, length, someone = owner, named = file.ref.artifactId) =>
    ask(
      someone,
      "files.read",
      { ref: file.ref, contentHash: file.contentHash, offset, length },
      `${named} from ${offset}, ${length}`,
    );
  /** `files.stat` for somebody who has the version `knownHash`. */
  const statKnown = ({ ref }, knownHash, someone, named) =>
    ask(
      someone,
      "files.stat",
      { ref, knownHash },
      `${named} for who has ${JSON.stringify(knownHash)?.slice(0, 9)} of it`,
    );
  /** The whole file in pieces of `length`, and whether it is what was described. */
  const download = async (file, length, someone = owner, named = file.ref.artifactId) => {
    const pieces = [];
    for (let offset = 0; offset < file.size; offset += length) {
      const { result } = await piece(file, offset, length, someone, named);
      if (!result) break;
      pieces.push(Buffer.from(result.data, "base64"));
    }
    const whole = Buffer.concat(pieces);
    record(`${named} is whole for ${someone.name}`, {
      size: whole.length === file.size,
      hash: sha256(whole) === file.contentHash,
    });
    return whole;
  };

  for (const someone of everyone) await ask(someone, "hello", HELLO, "");

  // ---------------------------------------------------------------- an agent's own

  /** A run of somebody's, once it asks whether its files are good, or has failed. */
  const begin = async (someone, workflowId) => {
    const vars = { phrase: PHRASE };
    const { result } = await daemon.call("runs.start", { workflowId, vars }, { as: someone.token });
    const { runId } = result;
    const over = ({ run }) => ["waiting", "failed", "succeeded"].includes(run.status);
    await daemon.until("runs.get", { runId }, over);
    return { runId, made: (await daemon.must("artifacts.list", { runId })).artifacts };
  };
  const hers = await begin(alice, "draws");
  const his = await begin(bob, "draws");
  const more = {};
  for (const workflow of ["spills", "lies", "forgets"]) {
    more[workflow] = await begin(alice, workflow);
    for (const { id, name } of more[workflow].made) await stat(id, alice, `${workflow}: ${name}`);
  }
  for (const { id, name } of hers.made)
    for (const someone of [alice, owner, bob]) {
      const file = await stat(id, someone, `her ${name}`);
      if (file) await download(file, 1_500, someone, `her ${name}`);
      await statKnown(file ?? { ref: ref(id) }, file?.contentHash ?? "0".repeat(64), someone, `her ${name}`);
      if (file) await statKnown(file, "0".repeat(64), someone, `her ${name}`);
    }

  // ---------------------------------------------------------------- types and names

  const { runId } = hers;
  const typed = [
    ...SHOWN.flatMap((mediaType) => Object.keys(HEADS).map((head) => [mediaType, head])),
    ...[...SPELLED, ...CLAIMED].flatMap((mediaType) => ["png", "jpeg", "svg"].map((head) => [mediaType, head])),
  ];
  for (const [mediaType, head] of typed) {
    const id = await put(runId, head, HEADS[head], { mediaType });
    await stat(id, owner, `${JSON.stringify(mediaType)} that begins as ${head}`);
  }
  for (const [name, path] of NAMES)
    for (const mediaType of NAMED_AS) {
      const id = await put(runId, name, HEADS.png, { path, mediaType });
      await stat(id, owner, `${JSON.stringify([name, path])} as ${mediaType}`);
    }

  // ---------------------------------------------------------------- pieces, and what is no request for one

  const long = await stat(await put(runId, "long", Buffer.from(Array.from({ length: 3_000 }, (_, i) => i % 251))));
  const [end, far] = [long.size, Number.MAX_SAFE_INTEGER];
  for (const offset of [0, 1, end - 1, end, end + 1, 1e15, far, far + 1, 1e300, -1, 0.5, "0", null, undefined, [0]])
    await piece(long, offset, 5);
  for (const length of [1, end, MIB, MIB + 1, 1e300, 0, -1, 1.5, "1", null, undefined]) await piece(long, 0, length);
  const whole = { ref: long.ref, contentHash: long.contentHash, offset: 0, length: 8 };
  for (const contentHash of [
    ...["0".repeat(64), long.contentHash.toUpperCase(), long.contentHash.slice(1), `${long.contentHash}0`, ""],
    ...[` ${long.contentHash}`, `${long.contentHash}\n`, 7, null, undefined, [long.contentHash]],
  ]) {
    await ask(
      owner,
      "files.read",
      { ...whole, contentHash },
      `for the hash ${JSON.stringify(contentHash)?.slice(0, 12)}`,
    );
    await statKnown(long, contentHash, owner, "long");
  }
  for (const other of [
    ...[undefined, null, 7, "artifact", [], {}, { kind: "artifact" }, { kind: "artifact", artifactId: "" }],
    ...[{ artifactId: long.ref.artifactId }, { kind: "Artifact", artifactId: long.ref.artifactId }],
    ...[{ kind: "workspace", runId, path: "/etc/passwd" }, { ...long.ref, path: "/etc/passwd" }, { kind: null }],
    ...[{ kind: "artifact", artifactId: 7 }, { kind: "artifact", artifactId: ["file-1"] }, { kind: "toString" }],
    ...[ref("file-none"), ref("../index"), ref("__proto__"), ref("x".repeat(5_000)), ref("\u0000"), ref("é\u202e")],
  ]) {
    await ask(owner, "files.stat", { ref: other }, `of ${JSON.stringify(other)?.slice(0, 90)}`);
    await ask(owner, "files.read", { ...whole, ref: other }, `of ${JSON.stringify(other)?.slice(0, 90)}`);
  }
  for (const params of [undefined, null, [], "file", { ...long.ref }, { ref: long.ref, contentHash: long.contentHash }])
    await ask(owner, "files.stat", params);
  await ask(owner, "files.read", { ...whole, more: 1 }, "with a field too many");
  await ask(owner, "files.read", {}, "with nothing");

  // ---------------------------------------------------------------- who may read

  const [demo] = (await daemon.must("artifacts.list", { kind: "spec" })).artifacts;
  const shotOf = ({ made }) => made.find(({ name }) => name === "shot");
  const targets = {
    "her shot": shotOf(hers),
    "his shot": shotOf(his),
    "the demo's spec": demo,
    "no file": { id: "file-none", contentHash: long.contentHash },
    "a file of no run": { id: await put("run_none", "stray", "Stray."), contentHash: sha256("Stray.") },
  };
  for (const someone of everyone) {
    for (const [named, { id, contentHash }] of Object.entries(targets)) {
      const file = await stat(id, someone, named);
      await piece(file ?? { ref: ref(id), contentHash }, 0, 8, someone, named);
    }
    for (const method of ["files.stat", "files.read"]) await ask(someone, method, { ref: 7 });
  }

  // ---------------------------------------------------------------- what a run protects

  const protect = (run, ...secrets) => execution.addSensitivity(run.runId, { sensitiveNames: [], secrets });
  await protect(
    his,
    { key: ["abcabc", 4711, true, null, ""], "a.b*c": { deep: "ab" } },
    "abcab",
    "é",
    "😀",
    "line\nbreak",
  );
  const { below, one, maybe } = chance();
  const WORDS = [
    ...["a", "b", "c", "ab", "abc", "abcab", "abcabc", "4711", "47", "11", "true", "tru", "TRUE", "é", "e", "\u0301"],
    ...["😀", "😁", "key", "ke", "a.b*c", "axbbc", "deep", "line\n", "break", "line\nbreak", "[REDACTED]", "null"],
    ...[PHRASE, PHRASE.slice(0, 7), PHRASE.slice(7), " ", "\n", "/", ".md"],
  ];
  const says = (most) => Array.from({ length: below(most + 1) }, () => one(WORDS)).join("");
  for (let i = 0; i < COUNT; i++) {
    const body = maybe(0.2) ? bytes(PNG, text(says(6))) : text(says(40));
    const mediaType = one(["text/plain", "text/markdown", "application/json", "image/png", "a/b", "image/svg+xml"]);
    const path = maybe(0.3) ? `/w/${says(3)}` : undefined;
    const file = await stat(await put(his.runId, says(4), body, { mediaType, path }), one([owner, bob]));
    if (file)
      for (let j = 0; j < 2; j++) await piece(file, below(file.size + 2), 1 + below(file.size + 1), one([owner, bob]));
  }
  // Values where the daemon goes from one part of a long text to the next, and characters that are cut there.
  for (const [named, start] of [
    ["ends with the first part", "x".repeat(MIB - Buffer.byteLength(PHRASE))],
    ["begins with the second part", "x".repeat(MIB)],
    ["lies across", "x".repeat(MIB - 3)],
    ["begins with a character cut", `x${"ü".repeat(MIB / 2)}`],
    ["comes after another that lies across", `${"x".repeat(MIB - 3)}abcabc`],
  ]) {
    const body = `${start}${PHRASE}${"y".repeat(MIB - 9)}${PHRASE}abcabcab${"z".repeat(50)}`;
    const id = await put(his.runId, named, body);
    const file = await stat(id, bob);
    const sent = await download(file, MIB, bob);
    record(`${named}: what is left of the value`, { values: sent.toString().split("[REDACTED]").length - 1 });
  }

  // ---------------------------------------------------------------- what changes between two pieces

  const log = await stat(await put(runId, "log", "start: a value of later, end"), alice);
  const late = await stat(
    await put(runId, "late", bytes(PNG, text("a value of later")), { mediaType: "image/png" }),
    alice,
  );
  for (const file of [log, late]) await piece(file, 0, 8, alice);
  await protect(hers, "a value of later");
  for (const file of [log, late]) {
    await piece(file, 8, 8, alice);
    const now = await stat(file.ref.artifactId, alice);
    if (now) await piece(now, 8, 8, alice);
  }

  const picture = bytes(PNG, text("a picture"));
  const shot = await stat(await put(runId, "kept", picture, { mediaType: "image/png" }), alice);
  const kept = blob(sha256(picture));
  const look = async (named) => {
    await stat(shot.ref.artifactId, alice, `a picture ${named}`);
    await piece(shot, 4, 8, alice, `a picture ${named}`);
  };
  await look("as it was put");
  renameSync(kept, `${kept}.away`);
  await look("whose contents are away");
  writeFileSync(kept, picture.toReversed());
  await look("with other contents of that size");
  truncateSync(kept, 3);
  await look("that is cut short");
  rmSync(kept);
  mkdirSync(kept);
  await look("that is a directory");
  rmSync(kept, { recursive: true });
  symlinkSync(`${kept}.away`, kept);
  await look("behind a link");
  rmSync(kept);
  renameSync(`${kept}.away`, kept);
  await look("that is back");
  utimesSync(kept, 1, 1);
  await look("that was touched");

  // The same id once more, as a store never has it: what is noted last counts.
  const again = async (named, more) => {
    const artifact = await artifacts.get(shot.ref.artifactId);
    await artifacts.index({ ...artifact, ...more });
    await look(named);
  };
  await again("by another name", { name: "renamed", path: "/w/renamed.gif" });
  await again("that is said to be a GIF", { mediaType: "image/gif" });
  await again("that is said to be text", { mediaType: "text/plain" });
  await again("that is said to be too large", { size: MOST + 1 });
  await again("of the largest size there is", { size: MOST });
  for (const contentHash of ["../../auth/daemon.token", "", sha256(picture).toUpperCase(), "0".repeat(64)])
    await again(`with the hash ${JSON.stringify(contentHash).slice(0, 12)}`, { contentHash });
  await again("with its own hash", { contentHash: sha256(picture) });

  // ---------------------------------------------------------------- many at once

  const large = bytes(PNG, Buffer.alloc(3 * MIB, "0123456789abcdefg"));
  const wide = [
    await stat(await put(runId, "wide", large, { mediaType: "image/png" })),
    await stat(await put(runId, "text", `${"0123456789abcdefg".repeat(200_000)}a value of later`)),
  ];
  utimesSync(blob(sha256(large)), 2, 2);
  const socket = await daemon.socket("alice's socket", { headers: { authorization: `Bearer ${alice.token}` } });
  const calls = Array.from({ length: 12 }, (_, i) => {
    const { ref, contentHash, size } = wide[i % 2];
    return { ref, contentHash, offset: i * 270_000, length: i % 3 === 0 ? MIB : Math.min(400_000, size) };
  });
  const answers = await Promise.all(calls.map((params, i) => socket.request(i + 1, "files.read", params)));
  answers.forEach((answer, i) => record(`piece ${i} of many on a socket`, legible(answer)));
  await Promise.all(calls.map((params) => daemon.call("files.read", params, { quiet: true }))).then((all) =>
    all.forEach((answer, i) => record(`piece ${i} of many over HTTP`, legible(answer))),
  );
  socket.close();

  const [first] = wide;
  await piece(first, 0, 8, bob);
  await piece(first, 0, 8, others[0]);
  await cli(["auth", "revoke", others[0].id]);
  await piece(first, 8, 8, others[0]);

  // ---------------------------------------------------------------- the largest

  /** A file of `size` zeros that takes no room, whatever its record says. */
  const hollow = async (size) => {
    const hash = createHash("sha256");
    const zeros = Buffer.alloc(16 * MIB);
    for (let left = size; left > 0; left -= zeros.length) hash.update(zeros.subarray(0, Math.min(left, zeros.length)));
    const contentHash = hash.digest("hex");
    writeFileSync(blob(contentHash), "");
    truncateSync(blob(contentHash), size);
    const artifact = await artifacts.get(first.ref.artifactId);
    const id = `file-${++count}`;
    await artifacts.index({ ...artifact, id, name: `${size} zeros`, mediaType: "a/b", contentHash, size: 1 });
    const file = await stat(id);
    if (file) for (const offset of [0, size - 5, size, size + 1]) await piece(file, offset, MIB);
    rmSync(blob(contentHash));
  };
  await hollow(MOST);
  await hollow(MOST + 1);
  // One that is too large only with its values replaced: each `~` becomes ten bytes.
  await protect(more.lies, "~");
  const grows = "~".repeat(Math.ceil(MOST / 10));
  for (const body of [grows.slice(1), grows]) {
    const id = await put(more.lies.runId, `${body.length} waves`, body);
    const file = await stat(id);
    if (file) await piece(file, file.size - 15, MIB);
    rmSync(blob(sha256(body)));
  }

  // ---------------------------------------------------------------- a run that cannot be read

  const { spills, lies, forgets } = more;
  const unreadable = {
    "the spill": spills.made[0],
    "the lie": lies.made[0],
    "an old text": await artifacts.get(await put(forgets.runId, "old", "From long ago.")),
  };
  const unread = async (named) => {
    for (const [file, { id, contentHash }] of Object.entries(unreadable))
      for (const someone of [owner, alice]) {
        await stat(id, someone, `${file} ${named}`);
        await piece({ ref: ref(id), contentHash }, 0, 8, someone, `${file} ${named}`);
      }
  };
  const inputs = ({ runId }) => join(store, "private-execution", `${runId}.inputs.json`);
  const saved = [inputs(spills), inputs(forgets)];
  const were = saved.map((file) => readFileSync(file));
  const [logOfLies, logOfForgets] = [lies, forgets].map(({ runId }) => storedLog(workspace, runId));
  await unread("as they were");
  writeFileSync(inputs(spills), "{}");
  logOfLies.write(["nonsense"]);
  // As a version wrote it that kept a run's inputs in its log.
  rmSync(inputs(forgets));
  const [created, ...rest] = logOfForgets.lines;
  const old = JSON.parse(created);
  delete old.payload.executionInputsStored;
  logOfForgets.write([JSON.stringify(old), ...rest]);
  await unread("whose run says nonsense, or is old");
  for (const file of saved) rmSync(file, { force: true });
  for (const log of [logOfLies, logOfForgets]) log.remove();
  await unread("whose run is gone");
  saved.forEach((file, i) => writeFileSync(file, were[i], { mode: 0o600 }));
  for (const log of [logOfLies, logOfForgets]) log.write(log.lines);
  await unread("whose run is back");

  // ---------------------------------------------------------------- without the flag, and only to read

  await daemon.stop();
  for (const [named, options] of [
    ["only to read", { args: ["--read-only"] }],
    ["without the flag", { env: { ORRERY_INCUBATING: "" } }],
    ["with the flag among the experimental", { env: { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "remote-files" } }],
  ]) {
    daemon = await start(options);
    record("a daemon", named);
    owner.token = daemon.token;
    for (const someone of [owner, alice, bob]) {
      const { result } = await ask(someone, "hello", HELLO, named);
      record(`its methods for ${someone.name}`, result.methods);
      await stat(first.ref.artifactId, someone);
      await piece(first, 0, 8, someone);
    }
    await daemon.stop();
  }
  const audit = readFileSync(join(workspace, "auth/audit.jsonl"), "utf8").trimEnd().split("\n");
  for (const line of audit.map((line) => JSON.parse(line)))
    if (line.operation?.startsWith("files.")) record(`audit: ${line.operation} ${line.code} ${line.reason}`, line);
}
