// Retry journals that TypeScript wrote, whole or stopped half way, with what TypeScript makes of them.
// See rust/crates/orrery-store/tests/store/admission_retry_vectors.rs.
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { CompactedRetryClaim, admissionRetryFaults } from "@orrery/core";
import { FileContinuationLocatorStore, FileExecutionStore, FileRetryClaimStore } from "@orrery/store";
import { inNewDirectory, tree } from "./written.mjs";

const scope = { workspaceId: "workspace é", principalId: "alice" };
const continuationId = "ct_00000000-0000-4000-8000-000000000001";

/** One claim of every phase, with and without a key. The first is the one that is compacted. */
const claims = [
  {
    kind: "run.admit",
    key: "key-1",
    command: { workflowId: "flow", requestId: "req_1", workItemId: 7, vars: { n: 1.5, é: "😀" } },
    binding: { admissionId: "adm_1", generation: 2, workflow: "flow" },
    result: { state: "accepted", admissionId: "adm_1", runId: "run_1", more: { a: [1] } },
  },
  {
    kind: "request.submit",
    key: "key-1",
    command: { requestId: "req_2" },
    binding: { requestId: "req_2" },
    result: { state: "accepted", admissionId: "adm_2", requestId: "req_2", runId: "run_2" },
  },
  { kind: "run.cancel", key: "key \u2028 3", command: null, binding: {}, result: null },
  { kind: "run.continue", command: { runId: "run_1", note: "n" }, binding: { continuationId, ...scope } },
  { kind: "input.answer", key: "key-5", command: ["a", { b: null }] },
];
const canonical = (claim) => JSON.stringify(claim.command);

class Stopped extends Error {}

const pointers = (names) => names.filter((name) => name.startsWith("retry_")).length;

/** Where a process stops: once it has published this, as the last of `names`. */
const stops = {
  "a claim without its pointer": (name, value) => name === "catalog.json" && value.pending?.ordinal === claims.length,
  "a claim without its entry in the index": (name, _value, names) =>
    name.startsWith("retry_") && pointers(names) === 10,
  "a compaction without its tombstone": (name, value) => name === "catalog.json" && value.compacting !== undefined,
  "a compaction that is not counted": (name, value) => value.tombstone === 1,
};

function open(dir) {
  const execution = new FileExecutionStore(dir);
  const retries = new FileRetryClaimStore({
    storeDir: dir,
    execution,
    faults: admissionRetryFaults,
    lockTimeoutMs: 5_000,
  });
  const locators = new FileContinuationLocatorStore({ storeDir: dir, execution, retries, lockTimeoutMs: 5_000 });
  return { retries, locators };
}

async function populate({ retries, locators }) {
  let first;
  for (const claim of claims) {
    const { record } = await retries.claim({ ...scope, kind: claim.kind }, claim.key, claim.command, canonical(claim));
    first ??= record;
    if (!claim.binding) continue;
    const bound = { ...record, phase: "bound", binding: claim.binding };
    await retries.lock(record.operationId, () => retries.write(bound));
    if (claim.kind === "run.continue")
      await locators.bind({
        schemaVersion: 1,
        continuationId,
        operationId: record.operationId,
        runId: "run_1",
        ...scope,
      });
    if (claim.result === undefined) continue;
    const accepted = { ...bound, phase: "accepted", result: claim.result };
    await retries.lock(record.operationId, () => retries.write(accepted));
  }
  await retries.compact(first.operationId, { check: async () => true });
}

/** What a lookup of a key says: its record, or that its claim is compacted. */
async function answer(lookup) {
  try {
    return { record: (await lookup) ?? null };
  } catch (error) {
    if (!(error instanceof CompactedRetryClaim)) throw error;
    return { compacted: error.operationId, matches: error.matches ?? null };
  }
}

async function readAll(dir) {
  const { retries, locators } = open(dir);
  const closed = await retries.closedWorkState();
  const batch = await retries.batch();
  const journal = {};
  const operations = {};
  for (const name of (await readdir(join(dir, "admission-retries"))).sort()) {
    journal[name] = await readFile(join(dir, "admission-retries", name), "utf8");
    if (!name.startsWith("retry_")) continue;
    const id = name.slice(0, -".json".length);
    operations[id] = {
      record: (await retries.read(id)) ?? null,
      tombstone: (await retries.tombstone(id)) ?? null,
    };
  }
  const keys = [];
  for (const claim of claims.filter((claim) => claim.key)) {
    const own = { ...scope, kind: claim.kind };
    const replay = (text) => answer(retries.claim(own, claim.key, claim.command, text).then(({ record }) => record));
    keys.push({
      found: await answer(retries.find(own, claim.key)),
      same: await replay(canonical(claim)),
      changed: await replay("changed"),
    });
  }
  return { closed, batch, journal, operations, keys, locators: await locators.batch() };
}

export default {
  journal: {
    async run({ stop }) {
      return inNewDirectory(async (dir) => {
        const stores = open(dir);
        const names = [];
        const publish = stores.retries.publish.bind(stores.retries);
        stores.retries.publish = async (name, value) => {
          await publish(name, value);
          names.push(name);
          if (stop && stops[stop](name, value, names)) throw new Stopped();
        };
        try {
          await populate(stores);
          if (stop) throw new Error(`never stopped: ${stop}`);
        } catch (error) {
          if (!(error instanceof Stopped)) throw error;
        }
        return { files: await tree(dir), reads: await readAll(dir) };
      });
    },
    cases: [undefined, ...Object.keys(stops)].map((stop) => ({
      name: stop ?? "whole",
      input: { stop, scope, claims },
    })),
  },
};
