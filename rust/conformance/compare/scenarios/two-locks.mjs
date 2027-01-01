/** Two daemons that write the same documents: one waits at a lock while the other one reads on. */
import { readdirSync } from "node:fs";
import { join } from "node:path";
import { leaveLock, sampleHolder, steady, trapLock } from "../../mixed/hands.mjs";

export const about = "the locks of plans, claims and the configuration between two daemons that write";
export const inFiles = "it holds the locks of files that a database has none of";

export async function session({ workspace, transcript, record, start }) {
  steady(transcript);
  const store = join(workspace, ".orrery");
  const first = await start();
  const second = await start();
  const owner = { as: second.token };
  record("writers", readdirSync(join(store, ".store-writers")).length);

  // One writes and waits. The other one reads on, and what the first said is not lost.
  const [{ id: planId }] = (await second.must("plans.list", {})).plans;
  const { risks } = await second.must("risks.list", { planId });
  const { decisions } = await second.must("decisions.list", { planId });
  const { claims } = await second.must("claims.list", {});
  const claim = claims[0].workItemId;
  const { config } = await second.must("config.get", { flatSchema: false });
  const patch = [{ path: "planning.planName", value: "Named late" }];
  for (const [path, method, params, read] of [
    [
      join(store, "risks.json.lock"),
      "risks.update",
      { planId, key: risks[0].key, status: "mitigating" },
      ["risks.list", { planId }],
    ],
    [
      join(store, "decisions.json.lock"),
      "decisions.reopen",
      { planId, key: decisions[0].key },
      ["decisions.list", { planId }],
    ],
    [
      join(store, "claims", `${encodeURIComponent(claim)}.json.lock`),
      "claims.release",
      { workItemId: claim, force: true },
      ["claims.list", {}],
    ],
    [
      join(workspace, "orrery.config.yaml.lock"),
      "config.set",
      { document: "config", patch, expectedRevision: config.revision },
      ["config.get", { flatSchema: false }],
    ],
  ]) {
    const lock = trapLock(path);
    const written = first.call(method, params, owner);
    await lock.reached();
    await second.call(...read);
    await lock.letGo();
    await written;
    await second.call(...read);
  }

  // The same locks, left by the dead. The configuration's is taken over only from a holder in this very
  // process space, whose end can be proved.
  await leaveLock(join(store, "risks.json.lock"));
  await second.call("risks.update", { planId, key: risks[0].key, status: "closed" });
  await leaveLock(join(workspace, "orrery.config.yaml.lock"), (await sampleHolder()).dead());
  const { revision } = (await second.must("config.get", { flatSchema: false })).config;
  await second.call("config.set", {
    document: "config",
    patch: [{ ...patch[0], value: "Named last" }],
    expectedRevision: revision,
  });
  await first.stop();
  await second.stop();
}
