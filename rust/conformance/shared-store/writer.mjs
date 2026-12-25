/**
 * One TypeScript process of ../shared-store.mjs, beside Rust ones on the same store. The same jobs, under
 * the same names, are in rust/crates/orrery-store/examples/shared_store.rs.
 */
import { unlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as pause } from "node:timers/promises";
import {
  activeStoreSwitch,
  beginStoreSwitch,
  fileStores,
  holdStoreWriter,
  liveStoreWriters,
  ownsClaim,
  ownsLease,
} from "@orrery/store";

const RUN = "run_01JEXAMP1E0000000000000000";
const AT = "2026-12-01T00:00:00.000Z";

const [job, dir, name, roundsText] = process.argv.slice(2);
const rounds = Number(roundsText);
const stores = fileStores(dir);
const say = (value) => process.stdout.write(`${JSON.stringify(value)}\n`);
const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const line = () => lines.next();

/** What only one process may do at a time: fails when another one is in it. */
async function alone(what) {
  const marker = join(dir, "..", `${what}.inside`);
  await writeFile(marker, "", { flag: "wx" }).catch((error) => {
    throw new Error(`${name} is not alone in ${what}: ${error.message}`);
  });
  await pause(1);
  await unlink(marker);
}

const request = (id, body) => ({
  id,
  title: "A request",
  body,
  source: { kind: "api" },
  labels: [],
  status: "new",
  workItemIds: [],
  runIds: [],
  createdAt: AT,
  updatedAt: AT,
});

const entry = (id) => ({
  id: `mem_${id}`,
  kind: "convention",
  owner: { kind: "shared" },
  place: { kind: "everywhere" },
  text: id,
  why: "why",
  sources: [{ kind: "run", ref: RUN }],
  trust: "inferred",
  level: "L1",
  status: "proposed",
  visibility: "private",
  validFrom: AT,
  supersedes: [],
  copies: [],
  origin: { kind: "agent" },
  createdAt: AT,
  updatedAt: AT,
});

const append = async (n) => {
  const update = { kind: "agent_message_chunk", text: `${name}:${n}` };
  const payload = { stepRunId: "step_1", sessionId: "sess_1", update };
  return (await stores.events.append({ type: "agent.update", runId: RUN, payload })).seq;
};

/** Memory gives up when others keep getting ahead of it, and says to try again. */
async function remember(added) {
  for (;;)
    try {
      return await stores.memory.append("ws-1", added);
    } catch (error) {
      if (error.code !== "RETRY_CONFLICT") throw error;
    }
}

const acquire = (resource) => stores.leases.acquire({ resource, holder: name, ttlMs: 60_000 });

const jobs = {
  async appends() {
    const seqs = [];
    for (let n = 0; n < rounds; n++) {
      seqs.push(await append(n));
      const id = `${name}-${n}`;
      const linked = { type: "request.linked", planId: "plan_1", origin: { kind: "api" }, payload: { requestId: id } };
      await stores.plan.journal.append(linked);
      const added = { type: "memory.added", origin: { kind: "agent" }, payload: { entry: entry(id) } };
      await remember(added);
    }
    return seqs;
  },
  async documents() {
    let conflicts = 0;
    for (let n = 0; n < rounds; n++) {
      await stores.requests.put(request(`${name}-${n}`, ""));
      for (;;) {
        const { doc, version } = await stores.requests.getVersioned("counter");
        const next = { ...doc, body: String(Number(doc.body) + 1) };
        if ((await stores.requests.putIfVersion(next, version)).ok) break;
        conflicts++;
      }
    }
    return conflicts;
  },
  async claims() {
    let lost = 0;
    for (let n = 0; n < rounds; n++) {
      const item = `item-${n % 3}`;
      const claim = { workItemId: item, runId: name, branch: "b", at: AT };
      while (!ownsClaim(await stores.claims.claim(claim), name, "b")) {
        lost++;
        await pause(1);
      }
      await alone(item);
      await stores.claims.release(item, name);
    }
    return lost;
  },
  async leases() {
    let lost = 0;
    for (let n = 0; n < rounds; n++) {
      let lease;
      while (!ownsLease((lease = await acquire(`run:${n % 3}`)), name)) {
        lost++;
        await pause(1);
      }
      await stores.leases.withOwnership(lease, () => alone(`lease-${n % 3}`));
      const renewed = await stores.leases.renew(lease);
      if (!renewed) throw new Error("the lease is still held");
      await stores.leases.release(renewed);
    }
    return lost;
  },
  /** Hold a lease, its lock and a claim's lock until killed. */
  async hold() {
    const lease = await acquire("run:held");
    await stores.claims.claim({ workItemId: "item-held", runId: "run-held", branch: "b", at: AT });
    holdStoreWriter(dir, { appVersion: "0.11.0", purpose: "held" });
    await stores.leases.withOwnership(lease, () =>
      stores.claims.release("item-held", "run-held", async () => {
        say("held");
        await pause(2 ** 31 - 1);
      }),
    );
  },
  /** Take over what a killed process held. */
  async take() {
    const lease = await acquire("run:held");
    const owned = ownsLease(lease, name);
    await stores.claims.release("item-held", "run-held");
    await stores.leases.release(lease);
    return { owned, writers: liveStoreWriters(dir).length };
  },
  async "append-until-killed"() {
    for (let n = 0; ; n++) {
      await append(n);
      if (n === 5) say("running");
    }
  },
  /** Register as a writer, or announce a switch, until the other process has looked. */
  async register() {
    const writer = holdStoreWriter(dir, { appVersion: "0.11.0", purpose: "daemon" });
    say("registered");
    await line();
    writer.release();
    const change = beginStoreSwitch(dir, "0.11.0");
    say("switching");
    await line();
    change.end();
    return "done";
  },
  async look() {
    const writers = liveStoreWriters(dir).map(({ at: _, ...writer }) => writer);
    let refused = null;
    try {
      holdStoreWriter(dir, { appVersion: "0.11.0", purpose: "look" }).release();
    } catch (error) {
      refused = error.message;
    }
    return { writers, switching: activeStoreSwitch(dir) !== undefined, refused };
  },
  async read() {
    const sorted = (list) =>
      list
        .map((value) => JSON.stringify(value))
        .sort()
        .map((text) => JSON.parse(text));
    return {
      events: await stores.events.read(RUN),
      plan: await stores.plan.journal.read("plan_1"),
      memory: await stores.memory.read("ws-1"),
      requests: await stores.requests.list(),
      claims: sorted(await stores.claims.list()),
      leases: sorted(await stores.leases.list()),
    };
  },
};

// All of them start together.
say("ready");
await line();
const answer = JSON.stringify((await jobs[job]()) ?? null);
// Exits once a long answer is written, not before.
process.stdout.write(`${answer}\n`, () => process.exit(0));
