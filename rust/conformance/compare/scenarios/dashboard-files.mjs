/**
 * The files of runs on the dashboard (#2547), behind `remote-files`: what `dashboard.files` lists to whom, and
 * what `GET /dashboard/api/files/<file>` sends a browser, of which type, in which part, and when it stops.
 */
import { createHash } from "node:crypto";
import { once } from "node:events";
import { rmSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { join } from "node:path";
import { newId } from "../../../../packages/core/dist/index.js";
import { headersOf } from "../daemon.mjs";
import { everyFeature } from "../features.mjs";
import { storesOf } from "../stores.mjs";
import { auditOf, credentialsOf, editCredential, paused, withWorkflows } from "./wire-auth.mjs";
import { pageOf } from "./wire-dashboard-browser.mjs";

export const about =
  "a run's files on the dashboard: the list, each file's headers and bytes, ranges, and what ends one";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace);

const PIECE = 1024 * 1024;
const FILES = "/dashboard/api/files/";
const SECRET = "sëcret-hunter2-value";
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const latin = (text) => Buffer.from(text, "latin1");
const PNG = latin("\x89PNG\r\n\x1a\n");
const picture = (...parts) => Buffer.concat([PNG, ...parts.map((part) => Buffer.from(part))]);

/** The same `length` bytes for both daemons. */
function noise(length) {
  let seed = 2547;
  return Buffer.from(
    Uint8Array.from({ length }, () => (seed = (Math.imul(seed, 1_664_525) + 1_013_904_223) >>> 0) >>> 24),
  );
}

/** More than the connections on the way hold of an answer nobody reads. */
const LARGE = picture(noise(24 * PIECE));
/** Artifacts: name, what the producer says it is, its bytes, and more of the record. */
const ARTIFACTS = [
  ["shot", "image/png", picture(noise(2 * PIECE + 77)), { path: "/work/out/shot.png" }],
  ["clip", "video/webm", latin("\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm")],
  ["sound", "audio/mpeg", latin("ID3\x04\0\0")],
  ["paper", "application/pdf", "%PDF-1.7\n"],
  ["page", "text/html", "<!doctype html><script>alert(1)</script>"],
  ["fake", "image/png", "<script>alert(1)</script>"],
  ["drawing", "image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg'/>"],
  ["notes", "text/markdown", `it is ${SECRET}`],
  [`../${SECRET} plan`, "image/png", picture("a name that holds a value")],
  ["secretive", "image/png", picture(SECRET)],
  ["empty", "image/png", ""],
  ["cod\u202egpj.exe", "image/gif", "GIF89a and more"],
  ["x\"\r\n\\%41;é\ud800'()*!.png", "image/png", picture("a name that would end its header")],
  ["long ".repeat(80), "image/jpeg", latin("\xff\xd8\xff\xe0 and more")],
  ["no type at all", "", picture("one")],
  ["huge", "video/mp4", "small in truth", { size: 256 * PIECE + 1 }],
  ["lost", "image/png", picture("its body is taken away")],
  ["orphan", "image/png", picture("made by no step"), { step: null }],
];
/** What agents returned: the step, the name, the type and the bytes. */
const MEDIA = [
  ["s-1", "../shots/checkout.png", "image/png", picture("returned")],
  ["s-2", undefined, "audio/mpeg", latin("ID3\x04\0\0")],
  ["s-2", `${SECRET}.webm`, "video/webm", latin("\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm")],
  ["s-2", "a type nobody knows", "model/gltf", "glTF"],
];

const tokenOf = (ref) => Buffer.from(JSON.stringify(ref)).toString("base64url");
const artifact = (artifactId) => tokenOf({ kind: "artifact", artifactId });

/** Puts a file beside a run of `workspace`, for the scenarios of the other listeners. Resolves with its address. */
export async function oneFile(workspace) {
  const { artifacts, events } = storesOf(workspace);
  const [runId] = (await events.listRuns()).sort();
  const body = Buffer.from("GIF89a and more");
  const record = {
    id: "one-file",
    kind: "generic",
    name: "one",
    mediaType: "image/gif",
    size: body.length,
    version: 1,
  };
  const made = { producedBy: { runId }, parents: [], data: {}, createdAt: new Date(0).toISOString() };
  await artifacts.put({ ...record, ...made, contentHash: sha256(body) }, body);
  return FILES + artifact("one-file");
}

/** Puts what the steps of these runs made beside them, while no daemon reads them. */
async function made(workspace, { gate, child, large, many }) {
  const { artifacts, events, execution, media } = storesOf(workspace);
  const put = async (runId, id, [name, mediaType, content, more = {}], at = 0) => {
    const body = Buffer.from(content);
    const { step = "s-1", ...rest } = more;
    const producedBy = { runId, ...(step && { stepRunId: step }) };
    const createdAt = new Date(at).toISOString();
    const record = { id, kind: "generic", name, mediaType, contentHash: sha256(body), size: body.length };
    await artifacts.put({ ...record, version: 1, producedBy, parents: [], data: {}, createdAt, ...rest }, body);
  };
  const returned = async (runId, [stepRunId, name, mediaType, content]) => {
    const body = Buffer.from(content);
    const contentHash = await media.put(body);
    const item = { id: newId("med"), mediaType, size: body.length, contentHash, ...(name && { name }) };
    const update = { kind: "tool_call_update", media: [item] };
    await events.append({ runId, type: "agent.update", payload: { stepRunId, sessionId: "a1", update } });
    return { kind: "media", runId, mediaId: item.id };
  };
  for (const [index, file] of ARTIFACTS.entries()) await put(gate, `file-${index}`, file, index * 1000);
  const refs = [];
  for (const item of MEDIA) refs.push(await returned(gate, item));
  await execution.addSensitivity(gate, { sensitiveNames: [], secrets: [SECRET, { token: 4242 }] });
  await put(child, "of-a-child", ["a child's", "image/png", picture("a child's")]);
  await put(large, "large", ["large", "image/png", LARGE]);
  for (let count = 0; count < 103; count++) await returned(many, ["s-1", `${count}.png`, "image/png", PNG]);
  await put(many, "one-of-many", ["one of many", "image/png", picture("one")]);
  return refs;
}

/** A hash in parts that are too short to be taken for a random id, which would only have to have a twin. */
const inParts = (hash) => hash.match(/.{1,8}/g).join(" ");
/** An answer that says which file an address stands for, in place of the address. */
function plain(value) {
  if (typeof value !== "object" || value === null) return value;
  if (Array.isArray(value)) return value.map(plain);
  const entries = Object.entries(value).map(([key, held]) => {
    if (key !== "file" || typeof held !== "string") return [key, plain(held)];
    return [key, JSON.parse(Buffer.from(held, "base64url").toString())];
  });
  return Object.fromEntries(entries);
}

const plainBytes = ({ length, sha256 }) => ({ length, sha256: inParts(sha256) });

/** One request for a file's bytes, read when `read` is called, until its end or the connection's. */
async function opened(to, { method = "GET", file, path = FILES + file, headers }) {
  const sent = request({ agent: false, ...to, method, path, headers });
  sent.end();
  const answer = await new Promise((resolve) => {
    sent.once("response", resolve);
    sent.on("error", (error) => resolve({ hungUp: error.code ?? error.message }));
  });
  if (answer.hungUp) return { drop() {}, read: () => answer };
  const parts = [];
  let cut = false;
  // Paused, it takes no more than fits on the way, and may be cut off all the same.
  answer.pause();
  answer.on("data", (part) => parts.push(part));
  answer.once("error", () => (cut = true));
  const over = once(answer, "close").catch(() => {});
  return {
    status: answer.statusCode,
    drop: () => sent.destroy(),
    async read() {
      answer.resume();
      await over;
      const bytes = Buffer.concat(parts);
      const headers = headersOf(answer.rawHeaders).map((line) => line.replace(/[0-9a-f]{64}/, inParts));
      const json = /^content-type: application\/json/im.test(headers.join("\n"));
      const body = json && bytes.length > 0 ? JSON.parse(bytes) : { length: bytes.length, sha256: sha256(bytes) };
      const length = json ? undefined : answer.headers["content-length"];
      const all = { status: answer.statusCode, headers, length, body: json ? body : plainBytes(body) };
      // How much came before the end is a matter of speed.
      return cut ? { ...all, body: "cut short" } : all;
    },
  };
}

export async function session({ workspace, start }) {
  const args = ["--dashboard"];
  const first = await start({ args });
  const people = {};
  const ids = {};
  const everything = { workflows: "*", runs: "all" };
  const { issue } = credentialsOf(first, env);
  for (const [name, options] of Object.entries({
    owner: { preset: "owner" },
    viewer: { preset: "viewer" },
    alice: { preset: "client", scope: { workflows: "*", runs: "owned" } },
    bob: { preset: "client", scope: { workflows: "*", runs: "owned" } },
    narrow: { permissions: ["runs.read", "artifacts.read"], scope: { workflows: ["wire-parent"], runs: "all" } },
    "runs only": { permissions: ["runs.read"], scope: everything },
    "files only": { permissions: ["artifacts.read"], scope: everything },
    "hosts only": { permissions: ["host.telemetry.read"], scope: everything },
    leaver: { preset: "viewer" },
    "less later": { preset: "viewer" },
  })) {
    const { id, token } = await issue(name.replace(" ", "-"), options);
    people[name] = token;
    ids[name] = id;
  }
  const begin = async (workflowId) => {
    const { runId } = await first.must("runs.start", { workflowId }, { as: people.alice });
    if (workflowId !== "wire-parent") await paused(first, runId);
    return runId;
  };
  const runs = { gate: await begin("wire-gate"), large: await begin("wire-gate"), many: await begin("wire-gate") };
  runs.parent = await begin("wire-parent");
  const children = await first.until("runs.list", { parentRunId: runs.parent }, ({ runs: found }) => found.length > 0);
  runs.child = children.result.runs[0].id;
  await paused(first, runs.child);
  await first.stop();
  const media = await made(workspace, runs);
  const [checkout] = media;
  rmSync(join(workspace, ".orrery/artifacts/blobs", sha256(ARTIFACTS.find(([name]) => name === "lost")[2])));

  // Without its flag there is neither the method nor the address, and the page's policy allows no file.
  const without = Object.fromEntries(
    Object.entries(everyFeature).map(([name, flags]) => [name, flags.replace(/(^|,)remote-files(?=,|$)/, "")]),
  );
  const plainly = await start({ args, env: without });
  await plainly.call("dashboard.files", { runId: runs.gate });
  {
    const page = pageOf(plainly);
    const cookie = await page.signIn("the viewer signs in", people.viewer);
    await page.rpc("dashboard.files", { runId: runs.gate }, { cookie });
    await page.ask("a file without the flag", "GET", FILES + artifact("file-0"), { cookie });
    await plainly.http("the page without the flag", { method: "GET", path: "/dashboard/" });
  }
  await plainly.stop();

  const daemon = await start({ args });
  const { record, url } = daemon;
  const audit = auditOf(daemon);
  const page = pageOf(daemon);
  await daemon.http("the page", { method: "GET", path: "/dashboard/" });

  // Which files a run has, for each caller, by its own credential and in a browser.
  const all = [...Object.entries(runs), ["none", "run_none"]];
  for (const [name, as] of Object.entries(people))
    for (const [which, runId] of all) {
      const answer = await daemon.call("dashboard.files", { runId }, { as, quiet: true });
      record(`${name}: the files of ${which}`, plain(answer));
    }
  const cookies = {};
  for (const [name, token] of Object.entries(people)) cookies[name] = await page.signIn(undefined, token);
  const inBrowser = async (step, name, params) => {
    const { body } = await page.rpc("dashboard.files", params, { cookie: cookies[name], quiet: true });
    record(step, plain(body));
    return body.result;
  };
  for (const name of ["viewer", "runs only"]) await inBrowser(`${name}'s page`, name, { runId: runs.gate });
  const { revision: since } = await inBrowser("the viewer's page again", "viewer", { runId: runs.gate });
  await inBrowser("what it has already", "viewer", { runId: runs.gate, since });
  await inBrowser("what somebody else has", "alice", { runId: runs.gate, since });
  for (const params of [{}, { runId: "" }, { runId: 7 }, { runId: runs.gate, x: 1 }, { runId: runs.gate, daemon: "x" }])
    await inBrowser(`asked with ${Object.keys(params)}`, "viewer", params);

  // Each file's bytes, as a picture of the page asks for them.
  const own = { host: url.host, "sec-fetch-site": "same-origin" };
  const to = page.connect;
  const ask = (file, { as = "viewer", cookie = cookies[as], headers, method, path } = {}) =>
    opened(to, { method, file, path, headers: { ...own, ...(cookie && { cookie }), ...headers } });
  const get = async (step, file, options) => {
    const answer = await (await ask(file, options)).read();
    record(step, answer);
    return answer;
  };
  for (const [index, [name]] of ARTIFACTS.entries()) {
    const title = JSON.stringify(name.slice(0, 20));
    await get(`GET ${title}`, artifact(`file-${index}`));
    await get(`HEAD ${title}`, artifact(`file-${index}`), { method: "HEAD" });
  }
  for (const [index, ref] of media.entries()) await get(`GET media ${index}`, tokenOf(ref));
  for (const as of Object.keys(people)) {
    await get(`${as} opens a file`, artifact("file-0"), { as, method: "HEAD" });
    await get(`${as} opens a child's`, artifact("of-a-child"), { as });
    await get(`${as} opens what an agent returned`, tokenOf(checkout), { as });
    await get(`${as} opens nothing`, artifact("nothing"), { as });
  }

  // A part of one, as a player asks for it.
  const shot = artifact("file-0");
  const { headers: of } = await get("its headers", shot, { method: "HEAD" });
  const etag = of
    .find((line) => line.startsWith("etag: "))
    .slice("etag: ".length)
    .replaceAll(" ", "");
  const size = ARTIFACTS[0][2].length;
  for (const range of [
    ...["bytes=0-0", "bytes=2-4", `bytes=${PIECE - 1}-${PIECE}`, `bytes=${PIECE}-`, "bytes=-3", `bytes=-${size + 9}`],
    ...[`bytes=${size - 2}-${size + 99}`, " BYTES=2-4 ", "bytes=2-99999999999999999999999999", "bytes=-0"],
    ...[`bytes=${size}-`, "bytes=99999999999999999999999999-", "bytes=4-2", "bytes=-", "bytes=0-1,5-6", "items=0-1"],
    ...["bytes=0 - 1", "bytes", ""],
  ])
    await get(`the part ${JSON.stringify(range)}`, shot, { headers: { range } });
  await get("a part, without its bytes", shot, { method: "HEAD", headers: { range: "bytes=2-4" } });
  await get("a part of nothing", artifact("file-10"), { headers: { range: "bytes=0-" } });
  for (const [step, tag] of [
    ["this version", etag],
    ["another version", `"${"0".repeat(64)}"`],
    ["this version, weakly", `W/${etag}`],
    ["a date", "Fri, 11 Dec 2026 12:00:00 GMT"],
  ])
    await get(`a part, if it is ${step}`, shot, { headers: { range: "bytes=2-4", "if-range": tag } });

  // What is no address of a file, and who may not ask for one at all.
  const gif = artifact("file-11");
  for (const [step, path] of [
    ["another order", tokenOf({ artifactId: "file-11", kind: "artifact" })],
    ["a word more", tokenOf({ kind: "artifact", artifactId: "file-11", path: "/etc/hostname" })],
    ["a file of the workspace", tokenOf({ kind: "workspace", runId: runs.gate, path: "README.md" })],
    ["of another run", tokenOf({ ...checkout, runId: runs.large })],
    ["of no run", tokenOf({ ...checkout, runId: "../runs/x" })],
    ["with an end", `${gif}=`],
    ["with more behind it", `${gif}/x`],
    ["as the page names it", encodeURIComponent(`${gif}%`)],
    ["not in base64", "..%2f..%2fetc%2fpasswd"],
    ["none", ""],
    ["much too long", "A".repeat(5000)],
    ["with a question", `${gif}?download=1`],
    ["with a token in it", `${gif}?token=${people.viewer}`],
  ])
    await get(`an address ${step}`, path);
  const gone = await page.signIn(undefined, people.viewer);
  await page.ask(undefined, "DELETE", "/session", { cookie: gone });
  const other = "https://evil.example";
  for (const [step, options] of [
    ["no cookie", { cookie: "" }],
    ["a made-up cookie", { cookie: `${cookies.viewer.split("=")[0]}=${"A".repeat(43)}` }],
    ["a cookie that signed out", { cookie: gone }],
    ["a credential in its place", { cookie: "", headers: { authorization: `Bearer ${people.viewer}` } }],
    ["another site", { headers: { "sec-fetch-site": "cross-site" } }],
    ["a neighbour's site", { headers: { "sec-fetch-site": "same-site" } }],
    ["a person who typed it", { headers: { "sec-fetch-site": "none" } }],
    ["another origin", { headers: { origin: other } }],
    ["an opaque origin", { headers: { origin: "null" } }],
    ["the page's own origin", { headers: { origin: url.origin } }],
    ["another name for this daemon", { headers: { host: "evil.example" } }],
    ["a client that does not say", { headers: { "sec-fetch-site": undefined } }],
    ["an older page", { headers: { "sec-fetch-site": undefined, "x-orrery-dashboard": "1" } }],
    ["a question behind a relay", { headers: { "x-forwarded-for": "192.168.7.7" } }],
    ["a POST", { method: "POST" }],
    ["a DELETE", { method: "DELETE" }],
    ["an OPTIONS", { method: "OPTIONS", headers: { origin: other, "access-control-request-method": "GET" } }],
  ]) {
    const headers = Object.fromEntries(Object.entries({ ...own, ...options.headers }).filter(([, value]) => value));
    const cookie = options.cookie ?? cookies.viewer;
    const from = { method: options.method, file: gif, headers: { ...headers, ...(cookie && { cookie }) } };
    record(`asked by ${step}`, await (await opened(to, from)).read());
  }
  await audit("files were opened");

  // Only so many at once for one session, until some are over.
  const large = artifact("large");
  const open = [];
  for (let count = 0; count < 33; count++) open.push(await ask(large));
  record(
    "33 at once",
    Object.entries(Object.groupBy(open, ({ status }) => status)).map(([at, { length }]) => [at, length]),
  );
  record("the last of them", await open.at(-1).read());
  await get("one for somebody else meanwhile", gif, { as: "alice" });
  for (const one of open) one.drop();
  for (const end = Date.now() + 10_000; Date.now() < end; await new Promise((next) => setTimeout(next, 50))) {
    const one = await ask(gif);
    one.drop();
    if (one.status === 200) break;
  }
  const whole = await get("the large one", large);
  record("is whole", [whole.body.length === LARGE.length, whole.body.sha256 === inParts(sha256(LARGE))]);

  // In the middle of one: its session, its credential, its contents or its permission goes.
  const { execution } = storesOf(workspace);
  const middle = async (step, name, change) => {
    const cookie = await page.signIn(undefined, people[name]);
    const one = await ask(large, { cookie });
    await change(cookie);
    // The daemon looks at its credentials once a second.
    await new Promise((next) => setTimeout(next, 1500));
    record(`${step}, in the middle`, await one.read());
    record(`${step}, then`, await (await ask(large, { cookie })).read());
  };
  await middle("signed out", "viewer", (cookie) => page.ask(undefined, "DELETE", "/session", { cookie }));
  await middle("the credential is revoked", "leaver", () => credentialsOf(daemon, env).revoke(ids.leaver));
  await middle("the credential may do less", "less later", () =>
    editCredential(workspace, ids["less later"], (one) => {
      one.permissions = one.permissions.filter((permission) => permission !== "artifacts.read");
    }),
  );
  const blob = join(workspace, ".orrery/artifacts/blobs", sha256(LARGE));
  await middle("other bytes take their place", "viewer", () => writeFileSync(blob, "something else"));
  writeFileSync(blob, LARGE);
  await middle("nothing happens", "viewer", () => undefined);
  const notes = [artifact("file-7"), artifact("file-13")];
  for (const [index, file] of notes.entries()) await get(`before a value is protected ${index}`, file);
  await execution.addSensitivity(runs.gate, { sensitiveNames: [], secrets: [" and more", "long long"] });
  for (const [index, file] of notes.entries()) await get(`after it ${index}`, file);
  await inBrowser("the list then", "viewer", { runId: runs.gate });
  await audit("files were cut short");
  await daemon.stop();
}
