/**
 * The files of runs on paired phones (#2548), behind `remote-files`: their names beside a run and beside what
 * waits, what each phone is told of a file, its bytes in pieces for whom the owner lets, and how often.
 */
import { createHash } from "node:crypto";
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { newId } from "../../../../packages/core/dist/index.js";
import { asking, line, prepareAgents, step } from "../acp-agents.mjs";
import { everyFeature } from "../features.mjs";
import { storesOf } from "../stores.mjs";
import { addWorkflows, auditOf, credentialsOf, GATED, paused } from "./wire-auth.mjs";
import { pair } from "./wire-devices.mjs";

export const about = "a run's files on phones: names in lists, bytes in pieces for whom the owner lets, and the limits";
export const env = everyFeature;

const PIECE = 256 * 1024;
const SECRET = "sëcret-hunter2-value";
const LATER = "protected-later";
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const latin = (text) => Buffer.from(text, "latin1");
const PNG = latin("\x89PNG\r\n\x1a\n");
const picture = (...parts) => Buffer.concat([PNG, ...parts.map((part) => Buffer.from(part))]);

/** The same `length` bytes for both daemons. */
function noise(length) {
  let seed = 2548;
  return Buffer.from(
    Uint8Array.from({ length }, () => (seed = (Math.imul(seed, 1_664_525) + 1_013_904_223) >>> 0) >>> 24),
  );
}

/** Artifacts: name, what the producer says it is, its bytes, and more of the record. */
const ARTIFACTS = [
  ["shot", "image/png", picture(noise(2 * PIECE + 77)), { path: "/work/out/shot.png" }],
  ["paper", "application/pdf", "%PDF-1.7\n"],
  ["fake", "image/png", "<script>alert(1)</script>"],
  ["drawing", "image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg'/>"],
  ["notes", "text/markdown", `it is ${SECRET}`],
  [`../${SECRET} plan`, "image/png", picture("a name that holds a value")],
  ["secretive", "image/png", picture(SECRET)],
  ["later", "image/png", picture(noise(PIECE), LATER)],
  ["empty", "image/png", ""],
  ["cod\u202egpj.exe", "image/gif", "GIF89a and more"],
  ["long ".repeat(80), "image/jpeg", latin("\xff\xd8\xff\xe0 and more")],
  ["no type at all", "", picture("one")],
  ["a long type", `image/${"x".repeat(300)}`, picture("two")],
  ["huge", "video/mp4", "small in truth", { size: 256 * 1024 * 1024 + 1 }],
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

/** Its agent paints the prompt, and in that is a value nobody else should see. */
const SECRETIVE = {
  id: "acp-secretive",
  name: "Mind the word",
  version: "1",
  inputSchema: { fields: { word: { type: "string", sensitive: true } } },
  ...line({ works: step("returns-media", { prompt: "{{ vars.word }}" }) }),
};

export function prepare(workspace) {
  prepareAgents(workspace, ["returns-media"], [SECRETIVE]);
  addWorkflows(workspace, GATED);
}

const idOf = (index) => `file-${index}`;
const indexOf = (name) => ARTIFACTS.findIndex(([known]) => known === name);
const artifactRef = (name) => ({ kind: "artifact", artifactId: idOf(indexOf(name)) });

/** Puts what the steps of `gate` and `ask` made beside their runs, while no daemon reads them. */
async function made(workspace, { gate, ask, many }) {
  const { artifacts, events, execution, media } = storesOf(workspace);
  const append = (runId, type, payload) => events.append({ runId, type, payload });
  for (const [index, [name, mediaType, content, more = {}]] of ARTIFACTS.entries()) {
    const body = Buffer.from(content);
    const { step: made = "s-1", ...rest } = more;
    const artifact = {
      id: idOf(index),
      kind: "generic",
      name,
      mediaType,
      contentHash: sha256(body),
      size: body.length,
      version: 1,
      producedBy: { runId: gate.runId, ...(made && { stepRunId: made }) },
      parents: [],
      data: {},
      createdAt: new Date(0).toISOString(),
      ...rest,
    };
    await artifacts.put(artifact, body);
    await append(gate.runId, "artifact.recorded", { stepRunId: made ?? "s-1", artifact });
  }
  const returned = async (runId, [stepRunId, name, mediaType, content]) => {
    const body = Buffer.from(content);
    const contentHash = await media.put(body);
    const item = { id: newId("med"), mediaType, size: body.length, contentHash, ...(name && { name }) };
    const update = { kind: "tool_call_update", media: [item] };
    await append(runId, "agent.update", { stepRunId, sessionId: "a1", update });
    return { kind: "media", runId, mediaId: item.id };
  };
  const refs = [];
  for (const item of MEDIA) refs.push(await returned(gate.runId, item));
  // The gate is about these, one of which there is not.
  const artifactIds = [...["shot", "paper", "lost"].map((name) => idOf(indexOf(name))), "nothing"];
  await append(gate.runId, "step.inputs", { stepRunId: gate.stepRunId, artifactIds });
  await execution.addSensitivity(gate.runId, { sensitiveNames: [], secrets: [SECRET, { token: 4242 }] });
  // An agent asks in the middle of its step, and has returned something by then; so has another step.
  await append(ask.runId, "step.scheduled", { stepRunId: "s-ask", nodeId: "n", nodeType: "agent", attempt: 1 });
  await append(ask.runId, "step.waiting", { stepRunId: "s-ask", on: "human" });
  refs.push(await returned(ask.runId, ["s-ask", "login.png", "image/png", picture("asked")]));
  refs.push(await returned(ask.runId, ["s-other", "not-asked.png", "image/png", picture("not asked")]));
  for (const [requestId, kind] of [
    ["ask-1", "permission"],
    ["ask-2", "question"],
  ]) {
    const asked = { requestId, kind, question: "May it, zebrafish?", options: [], context: {} };
    await append(ask.runId, "human.requested", { stepRunId: "s-ask", ...asked });
  }
  for (let count = 0; count < 103; count++) await returned(many.runId, ["s-1", `${count}.png`, "image/png", PNG]);
  return refs;
}

/** A hash in parts that are too short to be taken for a random id, which would only have to have a twin. */
const inParts = (hash) => hash?.match(/.{1,8}/g).join(" ");
/** An answer with its hashes in parts, and the hash of a piece in place of the piece. */
function plain(value) {
  if (typeof value !== "object" || value === null) return value;
  if (Array.isArray(value)) return value.map(plain);
  const entries = Object.entries(value).map(([key, held]) => {
    if (key === "contentHash") return [key, inParts(held)];
    if (key !== "data" || typeof held !== "string") return [key, plain(held)];
    const bytes = Buffer.from(held, "base64");
    const isBase64 = bytes.toString("base64") === held;
    return [key, { isBase64, length: bytes.length, sha256: inParts(sha256(bytes)) }];
  });
  return Object.fromEntries(entries);
}

export async function session({ workspace, start }) {
  const first = await start();
  const { issue } = credentialsOf(first, env);
  const carol = await issue("carol", { preset: "owner" });
  const robin = await issue("robin", { preset: "owner" });
  const gated = async (who, slug) => {
    const vars = { topic: { slug, title: slug } };
    const { runId } = await first.must("runs.start", { workflowId: "wire-gate", vars }, { as: who.token });
    const { result } = await first.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    await paused(first, runId);
    return { runId, stepRunId: result.inputs[0].stepRunId };
  };
  const runs = { gate: await gated(carol, "one"), many: await gated(carol, "many"), ask: await gated(robin, "his") };
  const { begin, story } = asking(() => first);
  const painted = await begin("returns-media");
  await story(painted);
  const vars = { word: SECRET };
  const admitted = { workflowId: "acp-secretive", idempotencyKey: "secretive", vars };
  const secretive = (await first.must("runs.admit", admitted)).runId;
  await story(secretive);
  await first.stop();
  const refs = await made(workspace, runs);
  const [checkout, , clip, unknown, asked] = refs;

  const everything = { workflows: "*", runs: "all" };
  const granted = { mode: "read-only", artifactBodies: "allowlisted" };
  const over = (daemon) => {
    const answer = async (name, method, params, phone) => {
      const answered = await daemon.call(method, params, { as: phone.token, quiet: true });
      daemon.record(`${name}: ${method}`, plain(answered));
      return answered.result;
    };
    return {
      answer,
      /** A phone of carol's with this policy. Every one has an allowance of its own. */
      async phone(name, { policy = granted, scope = everything } = {}) {
        const phone = await pair(daemon, name, { as: carol.token, scope });
        const { enrollmentId } = phone;
        // Said by its key first: that is how the comparison knows it in the requests that follow.
        daemon.record(name, { enrollmentId });
        await daemon.must("devices.setPolicy", { enrollmentId, policy }, { as: carol.token });
        return phone;
      },
      stat: (name, ref, phone) => answer(name, "mobile.fileStat", { ref }, phone),
      piece: (name, ref, contentHash, offset, phone, length = PIECE) =>
        answer(`${name} from ${offset}`, "mobile.filePiece", { ref, contentHash, offset, length }, phone),
      async lists(phone) {
        await daemon.call("mobile.session", {}, { as: phone.token });
        await daemon.call("mobile.runs", { limit: 2 }, { as: phone.token });
        for (const runId of [runs.gate.runId, runs.ask.runId, runs.many.runId, painted, secretive])
          await daemon.call("mobile.run", { runId }, { as: phone.token });
        for (const params of [{}, { limit: 1 }]) await daemon.call("mobile.attention", params, { as: phone.token });
      },
    };
  };

  // Without one of its two flags nothing of it is there.
  const without = (flag) =>
    Object.fromEntries(
      Object.entries(everyFeature).map(([name, flags]) => [
        name,
        flags
          .split(",")
          .filter((one) => one !== flag)
          .join(","),
      ]),
    );
  const plainly = await start({ env: without("remote-files") });
  {
    const { lists, phone, piece, stat } = over(plainly);
    const before = await phone("Before");
    await lists(before);
    await stat("no such method", artifactRef("shot"), before);
    await piece("no such method", artifactRef("shot"), "0".repeat(64), 0, before);
  }
  await plainly.stop();

  const daemon = await start();
  const audit = auditOf(daemon);
  const { answer, lists, phone, piece, stat } = over(daemon);
  const names = { policy: { mode: "read-only" } };
  const phones = {
    granted: await phone("Is granted bodies"),
    names: await phone("Is told names", names),
    own: await phone("Sees its own", { scope: { workflows: "*", runs: "owned" } }),
    narrow: await phone("Sees one workflow", { scope: { workflows: ["compare"], runs: "all" } }),
  };
  for (const one of Object.values(phones)) await lists(one);

  /** Describes each of `found` to a phone with this policy, and fetches it. So many spend a phone's allowance. */
  const fetched = async (title, options, found) => {
    for (let from = 0; from < found.length; from += 8) {
      const one = await phone(`${title} ${from}`, options);
      for (const [name, ref] of found.slice(from, from + 8)) {
        const described = await stat(`${title}, ${name}`, ref, one);
        const size = described?.file?.size ?? 0;
        const pieces = [];
        for (let offset = 0; described?.contentHash && offset < size; offset += PIECE) {
          const part = await piece(`${title}, ${name}`, ref, described.contentHash, offset, one);
          pieces.push(Buffer.from(part.data, "base64"));
        }
        if (pieces.length > 0)
          daemon.record(`${name}: the whole`, sha256(Buffer.concat(pieces)) === described.contentHash);
      }
    }
  };
  rmSync(join(workspace, ".orrery/artifacts/blobs", sha256(ARTIFACTS[indexOf("lost")][2])));
  const all = [
    ...ARTIFACTS.map(([name]) => [name.slice(0, 20), artifactRef(name)]),
    ...refs.map((ref, index) => [`media ${index}`, ref]),
  ];
  await fetched("With the grant", {}, all);
  await fetched("Without it", names, all);
  await fetched("None", { policy: { mode: "read-only", artifactBodies: "none" } }, all.slice(0, 2));
  await fetched("Its own", { scope: { workflows: "*", runs: "owned" } }, [
    ["shot", artifactRef("shot")],
    ["of robin's run", asked],
    ["of robin's run, as if of its own", { ...asked, runId: runs.gate.runId }],
    ["of its run, as if of robin's", { ...checkout, runId: runs.ask.runId }],
  ]);
  await fetched("Narrow", { scope: { workflows: ["compare"], runs: "all" } }, [
    ["shot", artifactRef("shot")],
    ["checkout", checkout],
  ]);

  // What is no file, and no piece of one.
  const none = await phone("Asks for what there is not");
  const hash = sha256(ARTIFACTS[indexOf("shot")][2]);
  for (const ref of [
    { kind: "artifact", artifactId: "nothing" },
    { ...checkout, runId: "run_none" },
    { ...checkout, runId: "../runs/x" },
    { ...checkout, mediaId: "med_00000000000000000000000000" },
    { ...checkout, mediaId: "%" },
    { kind: "media", mediaId: checkout.mediaId },
    { kind: "workspace", runId: runs.gate.runId, path: "/etc/passwd" },
    { ...artifactRef("shot"), path: "/etc/passwd" },
    { kind: "artifact", artifactId: "" },
    idOf(0),
    null,
  ]) {
    const named = JSON.stringify(ref, (key, value) => (["runId", "mediaId"].includes(key) ? undefined : value));
    const name = `the ref ${named}`;
    await stat(name, ref, none);
    if (ref?.kind !== "media") await piece(name, ref, hash, 0, none);
  }
  const shot = await phone("Asks for odd pieces");
  const ref = artifactRef("shot");
  const { size } = (await stat("odd pieces", ref, shot)).file;
  for (const [name, offset, length, more] of [
    ["at its end", size, 10],
    ["past the end", size + 1, 1],
    ["more than a piece", 0, PIECE + 1],
    ["nothing", 0, 0],
    ["before the start", -1, 1],
    ["half a byte", 0.5, 1],
    ["far past the end", Number.MAX_SAFE_INTEGER, 1],
    ["another version", 0, 1, { contentHash: "0".repeat(64) }],
    ["a hash in capitals", 0, 1, { contentHash: hash.toUpperCase() }],
    ["another file's version", 0, 1, { ref: artifactRef("paper") }],
    ["a word too many", 0, 1, { path: "x" }],
    ["an odd place", 65_537, 7],
    ["over the end", size - 3, 100],
  ])
    await answer(name, "mobile.filePiece", { ref, contentHash: hash, offset, length, ...more }, shot);
  for (const params of [{}, null, [], { ref, x: 1 }]) await answer("odd", "mobile.fileStat", params, shot);
  await answer("carol herself", "mobile.fileStat", { ref }, carol);
  await answer("carol herself", "mobile.filePiece", { ref, contentHash: hash, offset: 0, length: 1 }, carol);

  // In the middle of a file: a value is protected, the bytes are lost, the grant or the phone is taken back.
  const { execution } = storesOf(workspace);
  const later = artifactRef("later");
  const middle = async (name, file, change) => {
    const one = await phone(name);
    const described = await stat(name, file, one);
    await piece(name, file, described.contentHash, 0, one);
    await change(one);
    await piece(`${name}, then`, file, described.contentHash, 0, one);
    await stat(`${name}, then`, file, one);
  };
  const ofCarol = { as: carol.token };
  await middle("The grant is taken back", ref, ({ enrollmentId }) =>
    daemon.must("devices.setPolicy", { enrollmentId, ...names }, ofCarol),
  );
  await middle("The phone is taken back", ref, ({ enrollmentId }) =>
    daemon.must("devices.revoke", { enrollmentId }, ofCarol),
  );
  await middle("A value is protected", later, () =>
    execution.addSensitivity(runs.gate.runId, { sensitiveNames: [], secrets: [LATER] }),
  );
  const blob = join(workspace, ".orrery/media", sha256(MEDIA[0][3]));
  await middle("The bytes are lost", checkout, () => rmSync(blob));
  writeFileSync(blob, MEDIA[0][3]);
  await middle("Others take their place", checkout, () => writeFileSync(blob, "something else"));
  await stat("of a type phones are not sent", unknown, none);
  await stat("with a value in its name", clip, none);
  await audit("phones read files");

  // So many in a minute. The allowance comes back evenly over the minute, so a slow machine is let through a few
  // more, never fewer.
  const many = async (name, { least, most }, ask) => {
    const one = await phone(name);
    for (let count = 0; count < most; count++) {
      const { method, params } = await ask(count);
      const { error } = await daemon.call(method, params, { as: one.token, quiet: true });
      if (error?.code !== "MOBILE_RATE_LIMITED") continue;
      const { retryAfterMs, ...details } = error.details ?? {};
      const soon = retryAfterMs === undefined || retryAfterMs <= 60_000;
      daemon.record(`${name}: the first refusal`, { ...error, details, soon, early: count < least });
      return one;
    }
    daemon.record(`${name}: never refused`, most);
    return one;
  };
  const part = (name) => ({ contentHash: sha256(Buffer.from(ARTIFACTS[indexOf(name)][2])), offset: 0, length: 1 });
  const pieceOf = (name) => ({ method: "mobile.filePiece", params: { ref: artifactRef(name), ...part(name) } });
  const busy = await many("Pieces of one file", { least: 120, most: 1_000 }, () => pieceOf("paper"));
  // The reads beside them have their own allowance.
  await daemon.call("mobile.attention", { limit: 1 }, { as: busy.token });
  await stat("another file", ref, busy);
  // Both are held, so neither is prepared again.
  const turns = ["paper", "empty"];
  await many("Pieces of two files in turn", { least: 120, most: 1_000 }, (count) => pieceOf(turns[count % 2]));
  // Another value to look for each time, so each piece has its file prepared again.
  const most = 200;
  const protect = (count) =>
    execution.addSensitivity(runs.gate.runId, { sensitiveNames: [], secrets: [`found-nowhere-${count}`] });
  let added = 0;
  await many("Pieces of a file that changes", { least: 20, most }, async () => {
    await protect(added++);
    return pieceOf("paper");
  });
  // A slow machine is refused a few pieces later, and what is stored must not tell.
  while (added < most) await protect(added++);
  await many("Descriptions", { least: 20, most: 200 }, () => ({ method: "mobile.fileStat", params: { ref } }));
  await daemon.stop();
}
