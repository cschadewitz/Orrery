// A run's files as they are sent (packages/daemon/src/files, #2534): the type and the name that go with
// one, a protected value taken out of text a segment at a time or looked for in the rest, the bodies held
// between two pieces, and walks of made-up calls to `files.stat` and `files.read` over a store whose
// bodies and protected values change between the calls, and while a body is being prepared.
import { mkdtemp, rm, unlink, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { OrreryError, sha256 } from "@orrery/core";
import { FilesReadParamsSchema, FilesStatParamsSchema } from "@orrery/protocol";
import {
  FileArtifactStore,
  InMemoryArtifactStore,
  InMemoryExecutionStore,
  protectedNeedles,
  redactExecutionValue,
} from "@orrery/store";
import { artifactFiles } from "../../../packages/daemon/src/files/artifact.js";
import { servedMediaType } from "../../../packages/daemon/src/files/media-type.js";
import { FilesModel } from "../../../packages/daemon/src/files/model.js";
import { safeFileName } from "../../../packages/daemon/src/files/name.js";
import { PreparedBodies } from "../../../packages/daemon/src/files/prepared-bodies.js";
import { holdsProtected, redactTextBytes } from "../../../packages/daemon/src/files/protected-bytes.js";

const latin = (text) => Buffer.from(text, "latin1");
const sorted = (value) => Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));

function choices(random) {
  const below = (count) => Math.floor(random() * count);
  const one = (list) => list[below(list.length)];
  const some = (most, make) => Array.from({ length: below(most + 1) }, make);
  return { below, one, some, chance: (share) => random() < share };
}

const box = (size, major, ...brands) => {
  const head = Buffer.alloc(4);
  head.writeUInt32BE(size);
  return Buffer.concat([head, latin(`ftyp${major}\0\0\0\0${brands.join("")}`)]);
};
const ebml = (...rest) => Buffer.concat([Buffer.from([0x1a, 0x45, 0xdf, 0xa3]), ...rest]);
const docType = (size, name) => Buffer.concat([Buffer.from([0x42, 0x82, ...size]), latin(name)]);

const HEADS = [
  latin(""),
  latin("\x89PNG\r\n\x1a\n rest"),
  latin("\x89PNG\r\n\x1a"),
  latin("\xff\xd8\xff\xe0"),
  latin("\xff\xd8"),
  latin("GIF87a"),
  latin("GIF89a.."),
  latin("GIF88a"),
  latin("RIFF\0\0\0\0WEBPVP8 "),
  latin("RIFF\0\0\0\0WAVEfmt "),
  latin("RIFF\0\0\0\0WAV"),
  latin("OggS\0"),
  latin("ID3\x04"),
  latin("ID"),
  latin("%PDF-1.7"),
  latin("%PDF"),
  latin("plain text"),
  Buffer.from([0xff, 0xfb, 0x90, 0x00]),
  Buffer.from([0xff, 0xfb, 0x90]),
  box(16, "isom"),
  box(24, "avif", "mif1", "miaf"),
  box(24, "mif1", "avis", "heic"),
  box(20, "heic", "mif1", "avif"), // `avif` lies past the end that the box gives itself
  box(28, "qt  ", "M4A ", "mp42", "isom"),
  box(0xffffffff, "xxxx", "dash"), // a box that says it is larger than the file
  box(0, "xxxx", "dash"),
  box(24, "iso_", "zz"),
  box(24, "iso-", "mp4", "MSNV"),
  latin("\0\0\0\x18ftypisom"),
  ebml(docType([0x84], "webm")),
  ebml(latin("\x42\x86\x81\x01"), docType([0x40, 0x04], "webm")),
  ebml(docType([0x01, 0, 0, 0, 0, 0, 0, 0x04], "webm")),
  ebml(docType([0x00], "12345678webm")),
  ebml(docType([0x00], "webm")),
  ebml(docType([0x88], "matroska")),
  ebml(docType([], "")),
  ebml(latin("no type")),
  ebml(docType([0x84], "webx"), docType([0x84], "webm")),
];
const TYPES = [
  "image/png",
  "IMAGE/PNG",
  " image/png ",
  "\u00a0image/png\ufeff; q=1",
  "image/jpg",
  "image/jpeg; charset=binary",
  "image/gif",
  "image/webp",
  "image/avif",
  "image/svg+xml",
  "video/mp4",
  "audio/x-m4a",
  "audio/mp4",
  "video/webm",
  "audio/webm",
  "video/ogg",
  "audio/ogg",
  "application/ogg",
  "audio/mp3",
  "audio/mpeg",
  "audio/wave",
  "audio/x-wav",
  "audio/wav",
  "application/pdf",
];
/** Types that no client displays: the claim goes on, or not, whatever the file starts with. */
const CLAIMS = [
  "",
  "text",
  "text/",
  "/plain",
  "text/plain",
  "Text/Plain",
  "text/plain ",
  " text/plain",
  "text/plain\n",
  "text/plain\r\n",
  "text/plain\u00a0;charset=utf-8",
  "text/plain\ufeff",
  "text/plain\u2028",
  "text/plain\u0085",
  "text/plain; charset=utf-8",
  "text/plain; name=é",
  "text/plain; a\tb",
  "text/plain;\n",
  "text/plain;",
  "text/plain extra",
  "text/plain/extra",
  "text/plaïn",
  "te xt/plain",
  "a_1!#$&^.+-/b_2!#$&^.+-",
  "a%/b",
  "constructor",
  "__proto__",
  "to/string; <script>",
  "\u212aelvin/x",
  "image/pn\u0261",
  "application/vnd.orrery+json",
];

const NAMES = [
  "",
  " ",
  ".",
  "..",
  "...",
  "report",
  "report.md",
  "Report.MD",
  "shot.png",
  "shot.PNG",
  "shot.jpeg",
  "shot.tar.gz",
  ".env",
  ".env.local",
  "a.b.c. . .",
  "name. ",
  "  led by blanks.txt",
  "\u00a0nbsp\u00a0.txt\u00a0",
  "dir/inner/file.json",
  "dir\\inner\\file.yaml",
  "dir/ / ",
  "/",
  "C:\\Windows\\con?.txt",
  'a<b>c:d"e|f?g*h.csv',
  "..\\..\\etc\\passwd",
  "gpj.\u202eexe",
  "line\nbreak\r\t\0\u0085.txt",
  "para\u2028graph\u2029.md",
  "zero\u200bwidth\u200e\u200f\u061c.md",
  "soft\u00adhyphen.md",
  "😀.png",
  "日本語.txt",
  "file.extensionthatislong",
  "file.sixteencharacter",
  "file.é",
  "file.a_b",
  "file.",
  "x.webm",
  "x.weba",
  "x.OPUS",
  "x.jsonl",
  "é".repeat(120),
  `${"😀".repeat(49)}ab.md`,
  `${"x".repeat(300)}.html`,
  `${"x".repeat(196)}.png`,
  `${"x".repeat(197)}.png`,
];
const NAME_TYPES = [
  "text/plain",
  "TEXT/PLAIN; charset=utf-8",
  "image/png",
  "image/jpeg",
  "audio/ogg",
  "video/webm",
  "audio/webm",
  "application/yaml",
  "application/x-ndjson",
  "text/html ; x",
  "application/octet-stream",
  "constructor",
  "",
];
const NAME_SECRETS = [
  [],
  ["report"],
  ["ab", "abc", "."],
  ["png"],
  [".png", "shot"],
  ["/"],
  ["hun\u200eter"],
  ["hunter", 7],
];

const ALPHABETS = [
  ["a", "b"],
  ["a", "b", "é", "😀"],
  ["日", "本", "\u2028", "."],
  ["1", "2", "true", "[", "RED"],
];

/** Text of `alphabet`, and values that are found in it now and then. */
function text(choose, alphabet, most) {
  return choose.some(most, () => choose.one(alphabet)).join("");
}

function* redactions({ random }) {
  const choose = choices(random);
  for (let round = 0; round < 600; round++) {
    const alphabet = choose.one(ALPHABETS);
    const body = text(choose, alphabet, choose.one([4, 20, 90]));
    const secrets = choose.some(4, () =>
      choose.one([text(choose, alphabet, 5), { "": text(choose, alphabet, 3) }, 12, true]),
    );
    const size = Buffer.byteLength(body);
    yield {
      input: {
        body,
        secrets,
        segment: 1 + choose.below(choose.one([3, 12, size + 2])),
        max: choose.chance(0.3) ? choose.below(size * 2 + 12) : 1_000_000,
      },
    };
  }
}

function* searches({ random }) {
  const choose = choices(random);
  const bytes = [0x61, 0x62, 0xc3, 0xa9, 0x80, 0xff, 0x00];
  for (let round = 0; round < 300; round++)
    yield {
      input: {
        bytes: Buffer.from(choose.some(24, () => choose.one(bytes))),
        needles: choose.some(3, () => text(choose, ["a", "b", "é", "\0"], 3)).filter((needle) => needle !== ""),
      },
    };
}

/** What each call to `PreparedBodies.get` finds, and what is held after it. */
async function bodies({ max, calls }) {
  const held = new PreparedBodies(max, 60_000_000);
  const out = [];
  for (const { key, revision, size, omitted, fails, forget } of calls) {
    if (forget) held.forget(key);
    else {
      let made = false;
      const prepare = async () => {
        made = true;
        if (fails) throw new OrreryError("ARTIFACT_INVALID", "made to fail");
        return omitted
          ? { omitted: { reason: omitted, detail: `${key} ${revision}` } }
          : { bytes: Buffer.alloc(size), contentHash: `${key} ${revision}`, mediaType: "text/plain" };
      };
      const answer = await held.get(key, revision, prepare).then(
        (body) => ("omitted" in body ? body.omitted.detail : body.contentHash),
        (error) => error.code,
      );
      out.push([made ? "made" : "held", answer, held.heldBytes]);
      continue;
    }
    out.push(["forgotten", held.heldBytes]);
  }
  return out;
}

function* bodyWalks({ random }) {
  const choose = choices(random);
  for (let round = 0; round < 60; round++) {
    const keys = ["a", "b", "c", "d", "e"].slice(0, 2 + choose.below(4));
    yield {
      input: {
        max: choose.one([0, 10, 25]),
        calls: Array.from({ length: 30 }, () => ({
          key: choose.one(keys),
          revision: choose.one(["1", "1", "1", "2"]),
          size: choose.one([0, 1, 5, 9, 10, 11, 26]),
          ...(choose.chance(0.1) ? { omitted: choose.one(["gone", "protected"]) } : {}),
          ...(choose.chance(0.05) ? { fails: true } : {}),
          ...(choose.chance(0.08) ? { forget: true } : {}),
        })),
      },
    };
  }
  // One more than are held at most: the first is let go, and then found again as the newest.
  const many = Array.from({ length: 257 }, (_, index) => ({ key: `k${index}`, revision: "1", size: 0 }));
  yield { name: "more than 256", input: { max: 10, calls: [...many, many[1], many[0], many[1], many[2]] } };
}

const RUN = "run_files";
const HIDDEN = "run_hidden";
const FILE_MAX_BYTES = 268_435_456;

/** The daemon's file service over one store. A call may change the store while its body is being read. */
async function walk({ disk, steps }) {
  const dir = disk ? await mkdtemp(join(tmpdir(), "orrery-files-")) : undefined;
  try {
    const store = disk ? new FileArtifactStore(dir) : new InMemoryArtifactStore();
    const execution = new InMemoryExecutionStore();
    let during = [];
    let reads = 0;
    let written = 0;
    const change = async (step) => {
      const path = (id) => join(dir, "artifacts", "blobs", sha256(steps.find((s) => s.put === id).body));
      if (step.protect !== undefined) {
        const secrets = [step.protect];
        if (await execution.getInputs(RUN)) await execution.addSensitivity(RUN, { sensitiveNames: [], secrets });
        else
          await execution.putInputs({
            runId: RUN,
            workflowId: "w",
            workflowVersion: "1",
            vars: {},
            sensitiveNames: [],
            secrets,
          });
      } else if (step.lose) await unlink(path(step.lose)).catch(() => undefined);
      else if (step.write) {
        await writeFile(path(step.write), step.with);
        // The clock of a file system may stand still from one write to the next: this one does not.
        await utimes(path(step.write), ++written, written);
      }
    };
    const artifacts = {
      get: (id) => store.get(id),
      bodyIdentity: (artifact) => store.bodyIdentity(artifact),
      bytes: async (id) => {
        reads++;
        const now = during;
        during = [];
        for (const step of now) if (step.when === "before") await change(step);
        const bytes = await store.bytes(id);
        for (const step of now) if (step.when === "after") await change(step);
        return bytes;
      },
    };
    const files = new FilesModel({
      artifact: artifactFiles({
        stores: () => ({ artifacts, execution }),
        requireReadable: async ({ producedBy }) => {
          if (producedBy.runId === HIDDEN) throw new OrreryError("RUN_NOT_FOUND", "this history is not readable");
        },
        prepared: new PreparedBodies(),
      }),
    });
    const described = new Map();
    const out = [];
    for (const step of steps) {
      during = step.during ?? [];
      reads = 0;
      let answer;
      try {
        if (step.put) {
          const { put: id, body, run = RUN, size = body.length, ...rest } = step;
          await store.put(
            {
              id,
              kind: "generic",
              contentHash: sha256(body),
              size,
              version: 1,
              producedBy: { runId: run, stepRunId: "s", agentId: "claude" },
              parents: [],
              data: {},
              createdAt: "2026-01-05T09:00:00.000Z",
              ...rest,
            },
            body,
          );
        } else if (step.stat) {
          const found = await files.stat(
            FilesStatParamsSchema.parse({ ref: { kind: "artifact", artifactId: step.stat } }).ref,
          );
          if (found.file) described.set(step.stat, found.file);
          answer = found.file ? { file: sorted(found.file) } : { omitted: sorted(found.omitted) };
        } else if (step.read) {
          const file = described.get(step.read);
          const params = FilesReadParamsSchema.parse({
            ref: { kind: "artifact", artifactId: step.read },
            contentHash: step.hash ?? file?.contentHash ?? "0".repeat(64),
            offset: step.offset,
            length: step.length,
          });
          answer = sorted(await files.read(params));
        } else await change(step);
      } catch (error) {
        const said = dir ? error.message.replaceAll(dir, "<dir>") : error.message;
        answer = { error: error.code, says: said, ...(error.details ? { details: sorted(error.details) } : {}) };
      }
      // How often the store's bytes were read for it says whether a held body was used.
      if (answer) out.push([answer, reads]);
    }
    return out;
  } finally {
    if (dir) await rm(dir, { recursive: true, force: true });
  }
}

function* walks({ random }) {
  const choose = choices(random);
  const secrets = ["hunter2", "é😀", "a", "\0\x01", { token: "tok-1", pin: 42 }, "report", "", "hunter"];
  for (let round = 0; round < 160; round++) {
    const disk = choose.chance(0.6);
    const ids = ["one", "two", "three"].slice(0, 1 + choose.below(3));
    const bodyOf = () =>
      choose.chance(0.3)
        ? Buffer.concat([
            choose.one(HEADS),
            Buffer.from(choose.one(["", "hunter2", "\0\x01tok-1", "é😀"])),
            latin("\xff\xfe"),
          ])
        : Buffer.from(
            choose
              .some(12, () => choose.one(["hunter2", "é😀", "a", "42", " ", "tok-1", "report", "[RED", "hun", "ter"]))
              .join(""),
          );
    const steps = ids.map((id) => ({
      put: id,
      body: bodyOf(),
      name: choose.one(NAMES),
      mediaType: choose.one([...TYPES, ...CLAIMS, "text/plain", "text/markdown", "text/plain", "application/json"]),
      ...(choose.chance(0.4) ? { path: choose.one(NAMES) } : {}),
      ...(choose.chance(0.08) ? { run: HIDDEN } : {}),
      ...(!disk && choose.chance(0.1) ? { size: choose.one([FILE_MAX_BYTES, FILE_MAX_BYTES + 1]) } : {}),
    }));
    const changed = () => {
      const kind = disk ? choose.below(4) : 0;
      if (kind === 1) return { lose: choose.one(ids) };
      if (kind >= 2) {
        const id = choose.one(ids);
        // Its own bytes again, or others: the store refuses those, and does not say the file's name.
        return { write: id, with: choose.chance(0.6) ? steps.find((step) => step.put === id).body : bodyOf() };
      }
      return { protect: choose.one(secrets) };
    };
    const during = () =>
      choose.chance(0.2) ? { during: [{ ...changed(), when: choose.one(["before", "after"]) }] } : {};
    for (let count = 10 + choose.below(15); count > 0; count--) {
      const id = choose.chance(0.04) ? "absent" : choose.one(ids);
      const kind = choose.below(10);
      if (kind < 2) steps.push(changed());
      else if (kind < 6) steps.push({ stat: id, ...during() });
      else
        steps.push({
          read: id,
          offset: choose.one([0, 0, 1, 2, 5, 9, 40, 4000]),
          length: choose.one([1, 2, 7, 1_048_576]),
          ...(choose.chance(0.08) ? { hash: sha256("other") } : {}),
          ...during(),
        });
    }
    yield { input: { disk, steps } };
  }
}

export default {
  "media-type": {
    run: ({ declared, head }) => servedMediaType(declared, head),
    *cases() {
      for (const declared of TYPES) for (const head of HEADS) yield { input: { declared, head } };
      for (const declared of CLAIMS) yield { input: { declared, head: HEADS[1] } };
      // Every pair of the two bytes that say what kind of MPEG frame it is.
      for (let second = 0; second < 256; second += 1)
        for (const third of [0x00, 0x0c, 0x90, 0xef, 0xf0])
          yield { input: { declared: "audio/mpeg", head: Buffer.from([0xff, second, third, 0]) } };
    },
  },
  name: {
    run: ({ name, path, mediaType, secrets }) =>
      safeFileName({ name, path, mediaType }, (said) => redactExecutionValue(said, secrets)),
    *cases({ random }) {
      const choose = choices(random);
      for (const name of NAMES) for (const mediaType of NAME_TYPES) yield { input: { name, mediaType, secrets: [] } };
      for (let round = 0; round < 1200; round++)
        yield {
          input: {
            name: choose.chance(0.3) ? choose.one(NAMES) + choose.one(NAMES) : choose.one(NAMES),
            ...(choose.chance(0.7) ? { path: choose.one(NAMES) } : {}),
            mediaType: choose.one(NAME_TYPES),
            secrets: choose.one(NAME_SECRETS),
          },
        };
    },
  },
  redact: {
    // The needles as `artifact.ts` gives them: an empty one is no value to look for.
    run: async ({ body, secrets, segment, max }) => {
      const needles = protectedNeedles(secrets).filter((needle) => needle !== "");
      return (await redactTextBytes(Buffer.from(body), needles, max, segment))?.toString("utf8");
    },
    cases: redactions,
  },
  holds: { run: ({ bytes, needles }) => holdsProtected(bytes, needles), cases: searches },
  prepared: { run: bodies, cases: bodyWalks },
  walk: { run: walk, cases: walks },
};
