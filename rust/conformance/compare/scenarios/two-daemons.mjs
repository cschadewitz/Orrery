/** Two daemons on one workspace: what one writes the other reads, and neither writes over the other. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { quietCli, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "a second daemon beside the first, both reading and writing one store";
export const prepare = gated;

const greet = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };

export async function session({ workspace, home, transcript, record, start, cli }) {
  steady(transcript);
  const first = await start();
  await first.call("hello", greet);
  const second = await start();
  // Starting made a new token for the local owner. The first daemon knows that the old one is over.
  await first.call("hello", greet);
  const as = second.token;
  const both = [
    [first, { as }],
    [second, { as }],
  ];
  const [one, other] = both.map(([daemon, options]) => ({
    call: (method, params) => daemon.call(method, params, options),
    must: (method, params) => daemon.must(method, params, options),
  }));
  /** The same question to both. */
  const ask = async (method, params) => {
    for (const { call } of [one, other]) await call(method, params);
  };
  await ask("hello", greet);
  await ask("runs.list", { limit: 3 });

  // The plan: each decides something, and each then sees both.
  const [{ id: planId }] = (await one.must("plans.list", {})).plans;
  const { decisions } = await one.must("decisions.list", { planId });
  const { risks } = await other.must("risks.list", { planId });
  const { dependencies } = await other.must("dependencies.list", { planId });
  await one.call("decisions.reopen", { planId, key: decisions[0].key });
  await other.call("decisions.decide", { planId, key: decisions[0].key, option: decisions[0].options[1].key });
  await other.call("risks.update", { planId, key: risks[0].key, status: "mitigating" });
  await one.call("risks.update", { planId, key: risks[1].key, status: "accepted" });
  await one.call("risks.update", { planId, key: risks[0].key, status: "closed" });
  for (const [index, { id: dependencyId }] of dependencies.entries())
    await [one, other][index % 2].call("dependencies.waive", { planId, dependencyId, rationale: `Waived ${index}.` });
  for (const method of ["plan.get", "items.list", "decisions.list", "risks.list", "dependencies.list"])
    await ask(method, { planId });
  await cli(["plan", "risks"]);

  // Claims that the demo's runs hold.
  const { claims } = await one.must("claims.list", {});
  await one.call("claims.release", { workItemId: claims[0].workItemId, force: true });
  await other.call("claims.release", { workItemId: claims[0].workItemId, force: true });
  await other.call("claims.release", { workItemId: claims[1].workItemId, force: true });
  await ask("claims.list", {});

  // The configuration: the second's edit makes the first's revision a stale one.
  const file = join(workspace, "orrery.config.yaml");
  const revision = async ({ must }) => (await must("config.get", { flatSchema: false })).config.revision;
  const stale = await revision(one);
  const name = (value) => ({ document: "config", patch: [{ path: "planning.planName", value }] });
  await other.call("config.set", { ...name("Named by the second"), expectedRevision: await revision(other) });
  await one.call("config.set", { ...name("Named by the first"), expectedRevision: stale });
  await one.call("config.set", { ...name("Named by the first"), expectedRevision: await revision(one) });
  record("the file both edited", readFileSync(file, "utf8").split("\n"));
  await ask("config.get", { flatSchema: false });
  for (const { call, must } of [one, other]) {
    const { generation, config } = await must("config.get", { flatSchema: false });
    const expected = { expectedRevision: config.revision, expectedGeneration: generation.activeGeneration };
    await call("config.apply", expected);
  }
  writeFileSync(file, readFileSync(file, "utf8").replace("Named by the first", "Named by hand"));
  await ask("config.get", { flatSchema: false });

  // A credential made and taken back beside them is one for both, at once.
  const { token, credential } = JSON.parse(await cli(["auth", "issue", "reader", "--preset", "viewer", "--json"]));
  const read = async () => {
    for (const daemon of [first, second]) await daemon.call("runs.list", { limit: 1 }, { as: token });
  };
  await read();
  await cli(["auth", "revoke", credential.id]);
  await read();

  // Everybody writes at once: whoever starts, and three who ask for a credential. None is lost.
  const orrery = quietCli(workspace, home);
  const [third, ...issued] = await Promise.all([
    start(),
    ...["one", "two", "three"].map((name) => orrery(["auth", "issue", name, "--preset", "viewer", "--json"])),
  ]);
  for (const { stdout } of issued) await third.call("runs.list", { limit: 1 }, { as: JSON.parse(stdout).token });
  const credentials = (await orrery(["auth", "list"])).stdout.trim().split("\n");
  record("the credentials there are, in any order", credentials.map((line) => line.replace(/^\S+ /, "")).sort());
  await third.stop();

  // One ends. The other does not notice.
  await first.stop();
  await second.call("decisions.reopen", { planId, key: decisions[0].key }, { as: third.token });
  await second.stop();
}
