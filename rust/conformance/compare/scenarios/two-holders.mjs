/** A daemon stopped with a lock in its hands, and one beside it that wants the same: it waits, or takes it over. */
import { appendFileSync, existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { clearDeadWriters, holdLock, patient, stallUnder, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "locks and journals that one daemon holds, or dies with, before another one's eyes";
export const prepare = gated;

export async function session({ workspace, home, transcript, record, start }) {
  steady(transcript);
  const store = join(workspace, ".orrery");
  const first = patient(await start());
  const second = patient(await start());
  const owner = { as: second.token };
  const { call, must, until } = second;
  const ended = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
  const [{ id: planId }] = (await must("plans.list", {})).plans;
  const { risks } = await must("risks.list", { planId });

  // The configuration: the first holds it, so the second waits, and then hears that it is late.
  const { revision: expectedRevision } = (await must("config.get", { flatSchema: false })).config;
  const named = (value) => ({
    document: "config",
    patch: [{ path: "planning.planName", value }],
    expectedRevision,
  });
  const config = join(workspace, "orrery.config.yaml");
  const naming = await stallUnder(`${config}.lock`, config, home, () =>
    first.call("config.set", named("By the first"), { ...owner, quiet: true }),
  );
  record("who holds the configuration", naming.holder);
  await call("config.get", { flatSchema: false });
  const late = call("config.set", named("By the second"), { quiet: true });
  record("the second waits", await waits(second, late));
  await naming.letGo();
  // Which answer arrives first is a matter of speed.
  record("the first is told", await naming.acting);
  record("the second is told", await late);
  await call("config.get", { flatSchema: false });

  // A run that the first admitted, for the end.
  const keys = () => readdirSync(join(store, "private-execution")).filter((name) => /^admission-retry-key-/.test(name));
  const known = new Set(keys());
  const admission = {
    workflowId: "compare",
    vars: { topic: { slug: "handed", title: "the handed one" } },
    idempotencyKey: "handed",
  };
  const { runId, operationId } = await first.must("runs.admit", admission, owner);
  const question = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);

  // The risks: the first dies with their lock, and what the second waits to say is said.
  const file = join(store, "risks.json");
  const accepting = await stallUnder(`${file}.lock`, file, home, () =>
    first.call("risks.update", { planId, key: risks[0].key, status: "accepted" }, { ...owner, quiet: true }),
  );
  record("who holds the risks", accepting.holder);
  await call("risks.list", { planId });
  const closing = call("risks.update", { planId, key: risks[1].key, status: "closed" }, { quiet: true });
  record("the second waits", await waits(second, closing));
  await first.stop("SIGKILL");
  await accepting.gone();
  await accepting.acting;
  record("and then has its say", await closing);
  await call("risks.list", { planId });

  // It might as well have died in the middle of its journals: the plan's cut off in a line, and that of
  // admissions with the last one written ahead and no more. A database has no such line.
  const journal = join(store, "plans", `${planId}.jsonl`);
  if (existsSync(journal)) appendFileSync(journal, '{"id":"pev_');
  const letGo = await holdLock(join(store, "admission-retries", "catalog.lock"));
  const at = (name) => join(store, "admission-retries", name);
  const catalog = JSON.parse(readFileSync(at("catalog.json"), "utf8"));
  const { ref } = JSON.parse(readFileSync(at(`${operationId}.json`), "utf8"));
  const key = keys().find((name) => !known.has(name));
  const lookup = /^admission-retry-key-(.+)\.generation\.json$/.exec(key)[1];
  const ordinal = catalog.total;
  for (const name of [at(`${operationId}.json`), at(`entry-${ordinal}.json`), join(store, "private-execution", key)])
    rmSync(name);
  writeFileSync(at("catalog.json"), JSON.stringify({ ...catalog, pending: { ordinal, lookup, operationId, ref } }));
  await letGo();
  await call("runs.admit", admission);
  await call("admissions.get", { operationId });
  await call("risks.update", { planId, key: risks[0].key, status: "mitigated" });
  await call("plan.get", { planId });
  await call("inputs.answer", { requestId: question.result.inputs[0].id, optionId: "approve" });
  await until("runs.get", { runId }, ended);
  await second.stop();
  record("writers that died", clearDeadWriters(workspace));
}

/** Whether `answer` is still to come when `daemon` has answered something that was asked later. */
async function waits(daemon, answer) {
  let here = false;
  answer.then(() => (here = true));
  await daemon.call("runs.list", { limit: 1 }, { quiet: true });
  return !here;
}
