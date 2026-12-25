/** The files of runs in pieces, behind `remote-files`: what is sent, what is not and why, and to whom. */
import { createHash } from "node:crypto";
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileStores } from "../../../../packages/store/dist/index.js";

export const about = "a run's files in pieces: types, names, protected values, lost and damaged ones, and who may read";
export const env = { ORRERY_INCUBATING: "remote-files" };

const MIB = 1024 * 1024;
const SECRET = "sëcret-hunter2-value";
const LATER = "protected-later";
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const latin = (text) => Buffer.from(text, "latin1");
const PNG = latin("\x89PNG\r\n\x1a\n");

/** The same `length` bytes for both daemons. */
function noise(length) {
  let seed = 2534;
  return Buffer.from(
    Uint8Array.from({ length }, () => (seed = (Math.imul(seed, 1_664_525) + 1_013_904_223) >>> 0) >>> 24),
  );
}

/** Name, what the producer says it is, its bytes, and more of the artifact's record. */
const FILES = [
  ["shot", "image/png", Buffer.concat([PNG, noise(2 * MIB + 12_345)]), { path: "/work/out/shot.png" }],
  ["fake", "image/png", "<script>alert(1)</script>", { path: "fake.png" }],
  ["drawing", "image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg'/>"],
  ["sound", "audio/mp3", latin("ID3\x04\0\0")],
  ["clip.WEBM", "video/webm", latin("\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm")],
  ["paper", "application/pdf; version=1.7", "%PDF-1.7\n"],
  ["archive", "application/octet-stream", noise(300), { path: "out/archive.tar.gz" }],
  ["latin", "text/plain", latin("caf\xe9\r\n")],
  ["empty", "text/plain", ""],
  ["cod\u202egpj.exe", "text/markdown", "# a name that reads backwards"],
  ["C:\\work\\a<b>?.csv", "text/csv; charset=utf-8", "a,b\r\n1,2\r\n"],
  ["../../etc/passwd", "not a type", "root"],
  [`report ${SECRET}`, "text/markdown", `it is ${SECRET}, twice: ${SECRET}`],
  ["straddling", "text/plain", `${"a".repeat(MIB - 7)}${SECRET}${"é".repeat(MIB / 2)}${SECRET}\n`],
  ["picture", "image/png", Buffer.concat([PNG, Buffer.from(SECRET), noise(16)])],
  ["said to be text", "text/plain", Buffer.concat([latin("\xff"), Buffer.from(SECRET)])],
  ["later", "text/plain", `start ${LATER} end`],
  ["later picture", "image/png", Buffer.concat([PNG, Buffer.from(LATER)])],
  ["huge", "text/plain", "small in truth", { size: 256 * MIB + 1 }],
  ["lost", "text/plain", "its body is taken away before the daemon starts"],
  ["damaged", "text/plain", "its body is changed before the daemon starts"],
  ["replaced", "image/png", Buffer.concat([PNG, noise(1000)])],
];
const idOf = (index) => `file-${index}`;
const indexOf = (name) => FILES.findIndex(([known]) => known === name);

const blobOf = (workspace, name) => {
  const [, , body] = FILES[indexOf(name)];
  return join(workspace, ".orrery/artifacts/blobs", sha256(Buffer.from(body)));
};
const stores = (workspace) => fileStores(join(workspace, ".orrery"));
const protect = async (workspace, runId, secrets) => {
  const { execution } = stores(workspace);
  if (await execution.getInputs(runId)) await execution.addSensitivity(runId, { sensitiveNames: [], secrets });
  else
    await execution.putInputs({
      runId,
      workflowId: "demo",
      workflowVersion: "1",
      vars: {},
      sensitiveNames: [],
      secrets,
    });
};
let runId;

export async function prepare(workspace) {
  const { artifacts, events } = stores(workspace);
  runId = (await events.listRuns()).sort()[0];
  await protect(workspace, runId, [SECRET, { token: 4242 }]);
  for (const [index, [name, mediaType, content, more]] of FILES.entries()) {
    const body = Buffer.from(content);
    const artifact = {
      id: idOf(index),
      kind: "generic",
      name,
      mediaType,
      contentHash: sha256(body),
      size: body.length,
      version: 1,
      producedBy: { runId, stepRunId: "s-1", agentId: "claude" },
      parents: [],
      data: {},
      createdAt: new Date(0).toISOString(),
      ...more,
    };
    await artifacts.put(artifact, body);
  }
  rmSync(blobOf(workspace, "lost"));
  writeFileSync(blobOf(workspace, "damaged"), "something else");
}

/** A hash in parts that are too short to be taken for a random id, which would only have to have a twin. */
const inParts = (hash) => hash?.match(/.{8}/g).join(" ");
/** An answer with its hashes in parts, and the hash of a piece in place of the piece. */
function plain(value) {
  if (typeof value !== "object" || value === null) return value;
  if (Array.isArray(value)) return value.map(plain);
  const entries = Object.entries(value).map(([key, held]) => {
    if (key === "contentHash") return [key, inParts(held)];
    if (key !== "data") return [key, plain(held)];
    const bytes = Buffer.from(held, "base64");
    const isBase64 = bytes.toString("base64") === held;
    return [key, { isBase64, length: bytes.length, sha256: inParts(sha256(bytes)) }];
  });
  return Object.fromEntries(entries);
}

export async function session({ workspace, start, cli }) {
  const issued = async (name, ...options) => JSON.parse(await cli(["auth", "issue", name, ...options, "--json"])).token;
  const alice = await issued("alice", "--preset", "client", "--runs-scope", "owned");
  const watcher = await issued("watcher", "--preset", "viewer");

  const plainly = await start({ env: { ORRERY_INCUBATING: "" } });
  await plainly.call("files.stat", { ref: { kind: "artifact", artifactId: idOf(0) } });
  await plainly.call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await plainly.stop();

  const daemon = await start();
  await daemon.call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const ask = async (step, method, params, as) => {
    const answer = await daemon.call(method, params, { quiet: true, as });
    daemon.record(`${step}: ${method}`, plain(answer));
    return answer.result;
  };
  const refTo = (index) => ({ kind: "artifact", artifactId: idOf(index) });
  const stat = (name, step = name, as) => ask(step, "files.stat", { ref: refTo(indexOf(name)) }, as);
  const read = ({ ref, contentHash }, offset, length, step, as) =>
    ask(`${step} from ${offset}`, "files.read", { ref, contentHash, offset, length }, as);

  const described = {};
  for (const [name] of FILES) {
    const file = (await stat(name))?.file;
    if (!file) continue;
    described[name] = file;
    const pieces = [];
    for (let offset = 0; offset < file.size; offset += MIB)
      pieces.push(Buffer.from((await read(file, offset, MIB, name)).data, "base64"));
    const whole = Buffer.concat(pieces);
    daemon.record(`${name}: the whole`, [whole.length === file.size, sha256(whole) === file.contentHash]);
    await read(file, file.size, 10, `${name} at its end`);
  }

  const { shot, later, replaced, straddling } = described;
  for (const [step, offset, length, more] of [
    ["past the end", shot.size + 1, 1],
    ["more than a piece", 0, MIB + 1],
    ["nothing", 0, 0],
    ["before the start", -1, 1],
    ["half a byte", 0.5, 1],
    ["far past the end", Number.MAX_SAFE_INTEGER, 1],
    ["another version", 0, 1, { contentHash: "0".repeat(64) }],
    ["a hash in capitals", 0, 1, { contentHash: shot.contentHash.toUpperCase() }],
    ["another file's version", 0, 1, { ref: later.ref }],
    ["an odd place", 1_048_573, 7],
    ["over the end", shot.size - 3, 100],
  ])
    await read({ ...shot, ...more }, offset, length, step);
  await read(straddling, MIB - 9, 25, "where a value was");
  for (const ref of [
    { kind: "artifact", artifactId: "nothing" },
    { kind: "workspace", runId, path: "/etc/passwd" },
    { kind: "artifact", artifactId: idOf(0), path: "/etc/passwd" },
    { kind: "artifact", artifactId: "" },
    { artifactId: idOf(0) },
    idOf(0),
    null,
  ])
    await ask(`the ref ${JSON.stringify(ref)}`, "files.stat", { ref });
  await ask("a word too many", "files.stat", { ref: refTo(0), path: "/etc/passwd" });

  // A caller who may not see the run is told what one is told of a file there is not.
  for (const [who, token] of [
    ["alice", alice],
    ["watcher", watcher],
    ["nobody", "orca1.none"],
  ]) {
    await stat("shot", `${who} asks`, token);
    await read(shot, 0, 8, `${who} asks`, token);
    await ask(`${who} asks for nothing`, "files.stat", { ref: { kind: "artifact", artifactId: "nothing" } }, token);
  }

  // Between two pieces: a value is protected, a body is lost, another takes its place, and it comes back.
  await protect(workspace, runId, [LATER]);
  await read(later, 6, MIB, "after a value was protected");
  await stat("later", "after a value was protected");
  await stat("later picture", "after a value was protected");
  const [blob, body] = [blobOf(workspace, "replaced"), FILES[indexOf("replaced")][2]];
  for (const [step, change] of [
    ["while it is lost", () => rmSync(blob)],
    ["with another in its place", () => writeFileSync(blob, noise(body.length))],
    ["when it is back", () => writeFileSync(blob, body)],
  ]) {
    change();
    await read(replaced, 100, 100, step);
    await stat("replaced", step);
  }

  const socket = await daemon.socket("a socket");
  const { ref, contentHash } = shot;
  const framed = await socket.request(1, "files.read", { ref, contentHash, offset: MIB, length: MIB });
  daemon.record("a piece in a frame", plain(framed));
  socket.close();
  await daemon.stop();
}
