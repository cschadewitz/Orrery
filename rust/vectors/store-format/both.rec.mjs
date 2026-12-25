// The TypeScript half of crates/orrery-store-format/tests/both_at_once.rs, asked live only: it works on a store
// while a Rust process does. The Rust half is `Writer` there, and does the same things under the same names.
import { appendFileSync, existsSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setImmediate as turn } from "node:timers/promises";
import { keyedId, sha256 } from "@orrery/core";
import {
  asVersionedDocumentStore,
  fileStores,
  holdStoreWriter,
  liveStoreWriters,
  sqliteStores,
  switchStoreToFiles,
  switchStoreToSqlite,
} from "@orrery/store";

// A test that failed is not there to be waited for, nor to end a loop that has no end of its own.
let alone = false;
process.stdin.once("end", () => (alone = true));

const open = ({ store, backend }) => (backend === "sqlite" ? sqliteStores(store) : fileStores(store));

/** A journal's append lost its place to the other writer eight times in a row, wrote nothing and says so. */
async function again(append) {
  for (;;) {
    try {
      return await append();
    } catch (error) {
      if (error.code !== "RETRY_CONFLICT" || !error.message.endsWith("; try again")) throw error;
    }
  }
}

/** Where a journal put an event, once a read has shown it there, with no gap and nothing twice before it. */
function placed(event, events) {
  const gap = events.findIndex(({ seq }, i) => seq !== i);
  if (gap >= 0) throw new Error(`event ${gap} has seq ${events[gap].seq}`);
  if (events[event.seq]?.id !== event.id) throw new Error(`${event.id} is not at ${event.seq}`);
  return event.seq;
}

async function put(stores, write, id, body) {
  const artifact = { ...write, id, contentHash: sha256(body), size: Buffer.byteLength(body) };
  await stores.artifacts.put(artifact, body);
}

/** What the loops do to a store, by name. What one answers goes into the log. */
const deeds = {
  async events({ stores, write }) {
    const event = await stores.events.append(write);
    return placed(event, await stores.events.read(event.runId));
  },
  async plan({ stores, write }) {
    const event = await stores.plan.journal.append(write);
    return placed(event, await stores.plan.journal.read(event.planId));
  },
  async memory({ stores, write: { journal, input } }) {
    const event = await again(() => stores.memory.append(journal, input));
    return placed(event, await stores.memory.read(journal));
  },
  async peers({ stores, write: { scope, message }, label }) {
    const recipient = message.envelope.recipients[0];
    const decide = (state) => {
      // Time in a scope does not go back, so whoever writes later says a later time.
      const at = (seconds) => new Date(Date.UTC(2026, 11, 10, 0, 0, state.nextSeq + seconds)).toISOString();
      const messageId = keyedId("msg", label);
      return {
        ...message,
        at: at(0),
        envelope: { ...message.envelope, messageId, createdAt: at(0), expiresAt: at(3000) },
        deliveries: [{ recipient, seq: state.nextRecipientSeq[recipient] ?? 0 }],
      };
    };
    const { event } = await again(() => stores.peers.append(scope, decide));
    return placed({ seq: event.seq }, await stores.peers.read(scope));
  },
  /** Counts the request's title up. Answers how often the other's number came first. */
  async request({ stores, write: { id } }) {
    const requests = asVersionedDocumentStore(stores.requests);
    let current = await requests.getVersioned(id);
    for (let lost = 0; ; lost++) {
      // Always as long, so that the file of the collection is too: only its time and its inode tell it is another.
      const title = `${Number(current.doc.title) + 1}`.padStart(6, "0");
      const written = await requests.putIfVersion({ ...current.doc, title }, current.version);
      if (written.ok) return lost;
      current = written.current;
    }
  },
  /** One content under two ids. */
  "same-content": ({ stores, write, label, n }) => put(stores, write, `art-${label}`, `the same ${n}`),
  /** One id with two contents. */
  "same-id": ({ stores, write, label, n }) => put(stores, write, `art-both-${n}`, `by ${label}`),
  async lease({ stores, write: { resource }, me, note }) {
    let lease;
    for (;;) {
      lease = await stores.leases.acquire({ resource, holder: me });
      if (lease.holder === me) break;
      await turn();
    }
    note("holds");
    await stores.leases.withOwnership(lease, async () => note("writes"));
    if (!(await stores.leases.renew(lease))) throw new Error(`${me} lost its lease`);
    note("releases");
    await stores.leases.release(lease);
  },
  /** Answers whose the item is. */
  async claim({ stores, write, me, n }) {
    const workItemId = `item-${n}`;
    const { runId } = await stores.claims.claim({ ...write, workItemId, runId: me });
    // It frees what is its own only.
    if (runId !== me) await stores.claims.release(workItemId, me);
    return runId;
  },
};

/** Leave the other side a sign, and wait for its. */
async function meet(meeting, mine, theirs) {
  writeFileSync(join(meeting, mine), "");
  while (!existsSync(join(meeting, theirs))) {
    if (alone) throw new Error(`there will be no ${theirs}`);
    await turn();
  }
}

async function loop(input) {
  const { meeting, me, other, writes, first, steps, together, after } = input;
  const note = (...words) => appendFileSync(join(meeting, "log"), `${[me, ...words].join(" ")}\n`);
  const stores = open(input);
  try {
    for (let n = first, left = steps; left > 0 && !alone; n++) {
      if ((n - first) % together === 0) await meet(meeting, `${me}.${n}`, `${other}.${n}`);
      const label = `${me}-${n}`;
      for (const [deed, template] of writes) {
        const started = performance.now();
        const write = JSON.parse(template.replaceAll("<label>", label));
        const outcome = await deeds[deed]({ stores, write, me, n, label, note });
        note(deed, n, Math.round(performance.now() - started), outcome ?? "-");
      }
      if (!after || existsSync(join(meeting, after))) left--;
    }
  } catch (error) {
    writeFileSync(join(meeting, `${me}.failed`), error.stack);
    throw error;
  } finally {
    stores.close?.();
  }
}

async function everything(stores) {
  const [run, plan, journal, scope] = await Promise.all([
    stores.events.listRuns(),
    stores.plan.journal.listPlans(),
    stores.memory.list(),
    stores.peers.list(),
  ]);
  const each = (ids, read) => Promise.all(ids.map(async (id) => [id, await read(id)]));
  const artifacts = await stores.artifacts.list();
  return {
    events: await each(run, (id) => stores.events.read(id)),
    plan: await each(plan, (id) => stores.plan.journal.read(id)),
    memory: await each(journal, (id) => stores.memory.read(id)),
    peers: await each(scope, (id) => stores.peers.read(id)),
    requests: await stores.requests.list(),
    artifacts: await Promise.all(artifacts.map(async (one) => [one, await stores.artifacts.content(one.id)])),
    leases: await stores.leases.list(),
    claims: await stores.claims.list(),
  };
}

let running;
let held;

export default {
  /** Starts a loop, and answers this process's id while it runs. */
  start: {
    run(input) {
      running = loop(input);
      running.catch(() => {}); // `finish` says it
      return process.pid;
    },
  },
  finish: { run: () => running },
  pid: { run: () => process.pid },
  everything: {
    async run(input) {
      const stores = open(input);
      try {
        return await everything(stores);
      } finally {
        stores.close?.();
      }
    },
  },
  hold: {
    run({ store, who }) {
      held = holdStoreWriter(store, who);
      return process.pid;
    },
  },
  release: { run: () => held.release() },
  writers: { run: ({ store }) => liveStoreWriters(store) },
  /** Stops halfway when it is given a meeting, so that the other side can see it at work. */
  switch: {
    async run({ store, to, appVersion, meeting }) {
      const halfway = meeting ? () => meet(meeting, "switching", "seen") : undefined;
      const { status, epoch } =
        to === "sqlite"
          ? await switchStoreToSqlite(store, { appVersion, afterImport: halfway })
          : await switchStoreToFiles(store, { appVersion, afterExport: halfway });
      return { status, epoch };
    },
  },
};
