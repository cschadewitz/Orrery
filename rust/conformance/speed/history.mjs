/**
 * A long history for speed.mjs. A daemon takes longer for each step the more runs its store has, so thousands
 * of runs would take days to make. This copies finished ones instead: every record that a run leaves, with
 * ids and times of its own, encrypted and signed off as the store does it.
 *
 * Left out is the journal of retried commands, which an operator may compact (#399): one of the
 * hundred or so encrypted records of each run.
 */
import { createCipheriv, createDecipheriv, createHash, randomBytes, randomUUID } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { canonicalJson } from "../../../packages/engine/dist/admission-retry.js";

const digest = (value) => createHash("sha256").update(canonicalJson(value, false)).digest("hex");

const ALGORITHM = "aes-256-gcm";
/** A record is bound to the names of its directory and file (packages/store/src/protected-file.ts). */
const boundTo = (dir, name) => Buffer.from(`orca:protected-execution:v1:${basename(dir)}:${name}`);

function open(dir, key, name) {
  const { nonce, ciphertext, tag } = JSON.parse(readFileSync(join(dir, name), "utf8"));
  const decipher = createDecipheriv(ALGORITHM, key, Buffer.from(nonce, "base64"));
  decipher.setAAD(boundTo(dir, name));
  decipher.setAuthTag(Buffer.from(tag, "base64"));
  return decipher.update(Buffer.from(ciphertext, "base64"), undefined, "utf8") + decipher.final("utf8");
}

function seal(dir, key, name, text) {
  const nonce = randomBytes(12);
  const cipher = createCipheriv(ALGORITHM, key, nonce);
  cipher.setAAD(boundTo(dir, name));
  const ciphertext = Buffer.concat([cipher.update(text, "utf8"), cipher.final()]);
  const record = {
    version: 1,
    algorithm: ALGORITHM,
    nonce: nonce.toString("base64"),
    ciphertext: ciphertext.toString("base64"),
    tag: cipher.getAuthTag().toString("base64"),
  };
  writeFileSync(join(dir, name), JSON.stringify(record), { mode: 0o600, flag: "wx" });
}

const ID = /[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|[0-7][0-9A-HJKMNP-TV-Z]{25}/g;
const TIME = /\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g;
const LETTERS = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/** An id of the same kind. The first ten letters of a ULID are its time, and stores sort by them. */
function another(id, earlier) {
  if (id.includes("-")) return randomUUID();
  let time = [...id.slice(0, 10)].reduce((sum, letter) => sum * 32 + LETTERS.indexOf(letter), 0) - earlier;
  let text = "";
  for (let at = 0; at < 10; at++, time = Math.floor(time / 32)) text = LETTERS[time % 32] + text;
  return text + [...randomBytes(16)].map((byte) => LETTERS[byte % 32]).join("");
}

const GENERATION = ".generation.json";
const named = (kind, runId) => `${encodeURIComponent(`admission-execution-${kind}:${runId}`)}${GENERATION}`;

/** What the start of an admitted run is proved by (packages/engine/src/admission-execution.ts). */
function proofs(policy, attempt, start, [created, started], payloadOf) {
  const evidence = (event) => ({
    eventId: event.id,
    eventSeq: event.seq,
    executionPayloadRef: event.executionPayloadRef,
    eventDigest: digest(event),
    payloadDigest: digest(payloadOf(event)),
  });
  const newPolicy = { ...policy, creation: evidence(created) };
  const newAttempt = { ...attempt, policyDigest: digest(newPolicy) };
  return [newPolicy, newAttempt, { ...start, attemptDigest: digest(newAttempt), started: evidence(started) }];
}

const list = (storeDir, name) => JSON.parse(readFileSync(join(storeDir, name), "utf8"));

const admitted = (storeDir, workflowId) =>
  list(storeDir, "request-admissions.json").filter((admission) => admission.workflowId === workflowId);

/** How many runs of the workflow `workflowId` a store in files has. */
export const runsOf = (storeDir, workflowId) => admitted(storeDir, workflowId).length;

/** The id of the newest one. */
export const newestRun = (storeDir, workflowId) => admitted(storeDir, workflowId).at(-1).runId;

/** Add `count` copies of the runs of the workflow `workflowId`, each older than all there are, to a store in files. */
export function lengthen(storeDir, workflowId, count) {
  const secret = join(storeDir, "private-execution");
  const key = readFileSync(join(secret, ".execution-key"));
  const [requests, admissions] = [list(storeDir, "requests.json"), list(storeDir, "request-admissions.json")];

  // A daemon that is stopped at once may not have said yet that a request is done. Its copies would not be either.
  const done = new Set(requests.filter(({ status }) => status === "completed").map(({ id }) => id));
  const finished = admissions.filter((one) => one.workflowId === workflowId && done.has(one.requestId));
  const originals = finished.slice(-10).map((admission) => {
    const { runId, id: admissionId, requestId } = admission;
    const log = readFileSync(join(storeDir, "runs", `${runId}.jsonl`), "utf8");
    const events = log
      .trimEnd()
      .split("\n")
      .map((line) => JSON.parse(line));
    if (events.at(-1).type !== "run.completed") throw new Error(`${runId} has not succeeded`);
    const payloads = new Map(
      events.map(({ executionPayloadRef: ref }) => [ref, open(secret, key, `${ref}.payload.json`)]),
    );
    const [policy, attempt, start] = ["policy", "attempt", "start"].map((kind) =>
      JSON.parse(open(secret, key, named(kind, runId))),
    );
    const payloadOf = ({ executionPayloadRef }) => JSON.parse(payloads.get(executionPayloadRef)).payload;
    // If the proofs are made another way one day, say so, and do not measure a store that is refused.
    if (digest(proofs(policy, attempt, start, events, payloadOf)) !== digest([policy, attempt, start]))
      throw new Error("the proofs of an admitted run are no longer made as proofs() makes them");
    return {
      log,
      payloads,
      proof: JSON.stringify([policy, attempt, start]),
      inputs: [runId, admissionId].map((id) => [id, open(secret, key, `${id}.inputs.json`)]),
      listed: JSON.stringify([requests.find(({ id }) => id === requestId), admission]),
      own: new Set(
        [runId, admissionId, requestId, attempt.attemptId, ...payloads.keys()]
          .concat(events.flatMap(({ id, payload }) => [id, payload.stepRunId ?? id]))
          .map((id) => id.match(ID)[0]),
      ),
    };
  });
  if (originals.length === 0) throw new Error(`no run of ${workflowId} to copy`);
  const files = readdirSync(secret);
  if (files.some((name) => name.includes(".sensitivity.") && originals.some(({ own }) => own.has(name.match(ID)?.[0]))))
    throw new Error("the runs have records of a kind that is not copied");

  const added = [];
  for (let copied = 0; copied < count; copied++) {
    const original = originals[copied % originals.length];
    const earlier = (admissions.length + copied) * 60_000;
    const ids = new Map([...original.own].map((id) => [id, another(id, earlier)]));
    const renewed = (text) =>
      text
        .replace(ID, (id) => ids.get(id) ?? id)
        .replace(TIME, (time) => new Date(Date.parse(time) - earlier).toISOString());

    const log = renewed(original.log);
    const events = log
      .trimEnd()
      .split("\n", 2)
      .map((line) => JSON.parse(line));
    const payloads = new Map([...original.payloads].map(([ref, text]) => [renewed(ref), renewed(text)]));
    for (const [ref, text] of payloads) seal(secret, key, `${ref}.payload.json`, text);
    for (const [id, text] of original.inputs) seal(secret, key, `${renewed(id)}.inputs.json`, renewed(text));
    const payloadOf = ({ executionPayloadRef }) => JSON.parse(payloads.get(executionPayloadRef)).payload;
    const proof = proofs(...JSON.parse(renewed(original.proof)), events, payloadOf);
    for (const [at, kind] of ["policy", "attempt", "start"].entries())
      seal(secret, key, named(kind, events[0].runId), JSON.stringify(proof[at]));
    writeFileSync(join(storeDir, "runs", `${events[0].runId}.jsonl`), log, { flag: "wx" });
    added.push(JSON.parse(renewed(original.listed)));
  }
  added.reverse();
  const save = (name, items) => writeFileSync(join(storeDir, name), `${JSON.stringify(items, undefined, 2)}\n`);
  save("requests.json", [...added.map(([request]) => request), ...requests]);
  save("request-admissions.json", [...added.map(([, admission]) => admission), ...admissions]);
}
