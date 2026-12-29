/** The journal of keyed admissions between two daemons: one key is one run, whoever is asked and whoever dies. */
import { randomUUID } from "node:crypto";
import { readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import {
  clearDeadWriters,
  holdLock,
  leaveLock,
  leaveNobodys,
  lockHolder,
  patient,
  quietCli,
  soon,
  steady,
  trapLock,
} from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "keyed admissions and their locks, shared by two daemons";
export const prepare = gated;

const greet = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };

export async function session({ workspace, home, transcript, record, start, cli }) {
  steady(transcript);
  const retries = join(workspace, ".orrery", "admission-retries");
  const first = patient(await start());
  const second = patient(await start());
  const owner = { as: second.token };
  const { call, must, once: ask, until } = second;
  const { identity } = await must("hello", greet);
  const expectedScope = { principalId: "local-owner", workspaceId: identity.workspaceId };
  const admission = (idempotencyKey, more = {}) => ({
    workflowId: "compare",
    vars: { topic: { slug: idempotencyKey, title: `the ${idempotencyKey} one` } },
    idempotencyKey,
    ...more,
  });
  const waiting = (runId) => until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  const ownership = join(workspace, "auth", "ownership.json.lock");
  /** The run that is allowed to start now, and was not when this was last asked. */
  const seen = new Set();
  const allowed = () => {
    const names = readdirSync(join(workspace, ".orrery", "private-execution"));
    const runs = names.map((name) => /^admission-execution-policy%3A(.+)\.generation\.json$/.exec(name)?.[1]);
    const fresh = runs.filter((runId) => runId && !seen.has(runId));
    for (const runId of fresh) seen.add(runId);
    return fresh[0];
  };
  /**
   * The same, of the admission that `lock` stops when it wants to write who owns the run. Something else may
   * have come to the lock before it: whoever is asked again looks there once more, after it has answered.
   */
  const stoppedAt = async (lock) => {
    await lock.reached();
    return soon("the run that is allowed to start", allowed);
  };
  const find = (idempotencyKey) => call("admissions.find", { idempotencyKey, expectedScope });

  // Asked of one, then of the other: the same run. Another command under the key is refused by both. A run that
  // is accepted and not started yet would be started by whoever is asked again, so the first gets on with it.
  const { runId: once } = await first.must("runs.admit", admission("once"), owner);
  await waiting(once);
  await call("runs.admit", admission("once"));
  await call("runs.admit", admission("once", { vars: { topic: { slug: "x", title: "X" } } }));
  await find("once");
  allowed();
  await first.call("admissions.fence", { idempotencyKey: "fenced", workflowId: "compare", expectedScope }, owner);
  await call("runs.admit", admission("fenced"));

  // The first is in the middle of it: the run is made and allowed to start, and who owns it is written
  // under a lock that is ours.
  const operations = () => readdirSync(retries).filter((name) => /^retry_.*\.json$/.test(name));
  const before = new Set(operations());
  const ownerLock = trapLock(ownership);
  const slow = first.call("runs.admit", admission("slow"), owner);
  const slowRun = await stoppedAt(ownerLock);
  const operationId = operations()
    .find((name) => !before.has(name))
    .slice(0, -".json".length);
  record("its lock", lockHolder(join(retries, `${operationId}.lock`)));
  await call("runs.admit", admission("slow"));
  await find("slow");
  await call("admissions.get", { operationId });
  await call("admissions.reconcile", { operationId });
  await call("runs.get", { runId: slowRun });
  await ownerLock.letGo();
  await slow;
  await waiting(slowRun);
  await call("runs.admit", admission("slow"));

  // And dies there. The other one finishes what it began.
  const lostLock = trapLock(ownership);
  const lost = first.call("runs.admit", admission("lost"), { ...owner, quiet: true });
  const lostRun = await stoppedAt(lostLock);
  await first.stop("SIGKILL");
  await lost;
  await lostLock.undo();
  await call("runs.get", { runId: lostRun });
  await find("lost");
  await call("runs.admit", admission("lost"));
  await call("runs.admit", admission("lost"));
  await waiting(lostRun);
  await call("runs.list", { limit: 5 });

  // Locks that somebody else holds, or left. What cannot be proved dead is not taken, and it is said why.
  const catalog = join(retries, "catalog.lock");
  for (let beating = true; beating;) {
    const letCatalogGo = await holdLock(catalog);
    const refused = await ask("runs.admit", admission("held"), { quiet: true });
    await letCatalogGo();
    // A holder shows once a second that it lives. A daemon that waits a tenth of one may happen to see it.
    beating = refused.error?.details.holder.heartbeat === "beating";
    if (!beating) record("a lock that is held", refused);
  }
  const boot = "0".repeat(32);
  for (const [step, leave] of [
    ["another computer's", () => leaveLock(catalog, { host: "elsewhere" })],
    ["nobody's", () => leaveNobodys(catalog)],
    ["torn", () => leaveLock(catalog, { text: "" })],
    ["torn, of an earlier start of another computer", () => leaveLock(catalog, earlier(boot, "0".repeat(16)))],
    ["not a record", () => leaveLock(catalog, { text: "[]" })],
    ["of another process space", () => leaveLock(catalog, { domain: `linux:${randomUUID()}:pid:[1]`, machine: "x" })],
  ]) {
    await leave();
    record(`a lock that is ${step}`, null);
    await ask("runs.admit", admission("held"));
    rmSync(catalog, { recursive: true });
  }
  // This one names a process that has ended.
  await leaveLock(catalog);
  const { runId: held } = await must("runs.admit", admission("held"));
  await waiting(held);
  await cli(["admissions"]);
  // It counts them by kind, in the order it finds the files.
  const { stdout } = await quietCli(workspace, home)(["store", "retries"]);
  const { catalog: listed, claims } = JSON.parse(stdout);
  record("orrery store retries", { listed, phases: claims.byPhase, kinds: Object.entries(claims.byKind).sort() });
  await second.stop();
  record("writers that died", clearDeadWriters(workspace));
}

/** The token of a holder in another start of a computer: its name alone says so. */
const earlier = (boot, machine) => ({ text: "", name: `owner.1.${boot}-${machine}-${randomUUID()}.json` });
