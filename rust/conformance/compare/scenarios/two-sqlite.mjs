/** A store moved from files to SQLite and back: not under a daemon's hands, and then for two daemons at once. */
import { needsPosix } from "../systems.mjs";
import { randomUUID } from "node:crypto";
import { existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { hostname } from "node:os";
import { join } from "node:path";
import { clearDeadWriters, deadPid, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "converting the store to SQLite, two daemons and the command line on it, and going back";
export const inFiles = "it converts the store itself";
export const prepare = gated;

const greet = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };

export async function session({ workspace, transcript, record, start, cli }) {
  needsPosix("Orrery converts no store on Windows yet (#947)");
  steady(transcript);
  const files = join(workspace, ".orrery");
  const writers = join(files, ".store-writers");
  const ended = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

  // Not while a daemon has it open, and not because somebody asks a daemon that is not the app's.
  const before = await start({ env: { ORRERY_STORE_SWITCH: `sqlite:${"0".repeat(64)}` } });
  await before.call("hello", greet);
  await cli(["store", "sqlite", "convert"]);
  await before.stop();

  // Nor while another computer may have it open. A process that has ended is no obstacle.
  const entry = (pid, host) => {
    const path = join(writers, `${pid}.${randomUUID()}.json`);
    const since = new Date().toISOString();
    writeFileSync(path, `${JSON.stringify({ pid, host, appVersion: "0.10.0", purpose: "orrery", since })}\n`);
    return path;
  };
  const elsewhere = entry(1, "elsewhere");
  await cli(["store", "sqlite", "convert"]);
  rmSync(elsewhere);
  const dead = entry(deadPid(), hostname());
  await cli(["store", "sqlite", "convert"]);
  record("the entry of the dead one is there", existsSync(dead));

  // Two daemons on it.
  const first = await start();
  const second = await start();
  const owner = { as: second.token };
  const { call, must, until } = second;
  await call("hello", greet);
  await call("runs.list", { limit: 3 });
  const [{ id: planId }] = (await must("plans.list", {})).plans;
  const { risks } = await must("risks.list", { planId });
  await first.call("risks.update", { planId, key: risks[0].key, status: "mitigating" }, owner);
  await call("risks.update", { planId, key: risks[1].key, status: "accepted" });
  await first.call("risks.list", { planId }, owner);
  await cli(["plan", "risk", risks[0].key, "--status", "closed"]);
  await call("risks.list", { planId });
  const submit = async (slug) => {
    const vars = { topic: { slug, title: `the ${slug} one` } };
    const request = { title: `The ${slug} run`, body: "Into the database.", workflowId: "compare", vars };
    const { runId } = await first.must("requests.submit", request, owner);
    const { result } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return { runId, requestId: result.inputs[0].id };
  };
  const one = await submit("one");
  await call("inputs.answer", { requestId: one.requestId, optionId: "approve" });
  await until("runs.get", { runId: one.runId }, ended);
  await first.call("runs.events", { runId: one.runId }, owner);

  // One is killed, and the other one goes on with its run.
  const two = await submit("two");
  await first.stop("SIGKILL");
  await call("inputs.answer", { requestId: two.requestId, optionId: "reject" });
  await until("runs.get", { runId: two.runId }, ended);
  await cli(["store", "sqlite", "verify"]);
  await second.stop();
  record("writers that died", clearDeadWriters(workspace, ".orrery-sqlite"));

  // Back to the files, which know nothing of all that, and which are written once more.
  const config = join(workspace, "orrery.config.yaml");
  const converted = readFileSync(config, "utf8");
  // With another name for the plan, or nothing would tell what this start saved from what the first one did.
  const returned = converted.replace(/^(storeDir: .+)-sqlite$/m, "$1").replace("planName: Demo plan", "planName: Back");
  writeFileSync(config, returned);
  const back = await start();
  await back.call("hello", greet);
  await back.call("runs.list", { limit: 3 });
  await back.call("risks.update", { planId, key: risks[1].key, status: "realized" });
  await back.stop();
  record("writers", readdirSync(writers).length);

  // The database's daemon is not told; `store format` says it.
  writeFileSync(config, converted);
  await cli(["store", "format"]);
  const again = await start();
  await again.call("runs.list", { limit: 3 });
  await again.call("risks.list", { planId });
  await again.stop();
}
