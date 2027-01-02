/**
 * A hub says that a restart is pending without taking anything from the saved file (#2331).
 *
 * The Fleet read compares the saved `dashboard.members` with the running list, so it reads the
 * configuration file while the daemon runs. Everything else in that file waits for the restart:
 * here the file also turns on `tailnet-hosts`, which `agents.list` shows as `pools` as soon as the
 * process has the flag.
 *
 * Needs `pnpm run build`: it runs the compiled CLI.
 */
import { rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";

const remote = (id: string) => ({ id, destination: `ci@${id}.example` });
const config = (members: string[], experimental?: Record<string, boolean>) =>
  JSON.stringify({
    version: 1,
    workflows: [],
    templates: [],
    remotes: [remote("build-box"), remote("spare-box")],
    dashboard: { members },
    ...(experimental ? { experimental } : {}),
  });

describe("a hub whose saved configuration changed (#2331)", () => {
  let hub: TestDaemon;
  const file = () => join(hub.dir, "orrery.config.yaml");

  beforeAll(async () => {
    hub = await startTestDaemon({
      name: "restart-pending-2331",
      env: { ORRERY_EXPERIMENTAL: "daemon-dashboard" },
      config: config(["build-box"]),
    });
  }, 60_000);
  afterAll(async () => {
    await hub?.close();
  });

  const read = async (method: string) => {
    const answer = await hub.call(method, {});
    if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
    return answer.result as Record<string, unknown>;
  };
  const fleet = async () => (await read("dashboard.fleet"))["data"] as { configuredMembers?: string[] };
  /** The next read of the file: the hub keeps one for a few seconds. */
  const fleetOnce = (wanted: string[] | undefined) =>
    expect.poll(async () => (await fleet()).configuredMembers, { timeout: 15_000, interval: 250 }).toEqual(wanted);

  it("names the saved members, and turns on nothing the file turns on", async () => {
    expect((await fleet()).configuredMembers).toBeUndefined();
    expect(await read("agents.list")).not.toHaveProperty("pools");

    await writeFile(file(), config(["build-box", "spare-box"], { "tailnet-hosts": true }));
    await fleetOnce(["build-box", "spare-box"]);
    expect(await read("agents.list")).not.toHaveProperty("pools");
  }, 30_000);

  it("says nothing while the file cannot be read, and again once it can", async () => {
    await writeFile(file(), "{ not a configuration");
    await fleetOnce(undefined);
    await rm(file());
    expect((await read("dashboard.fleet"))["kind"]).toBe("fleet");
    await writeFile(file(), config([]));
    await fleetOnce([]);
  }, 45_000);

  it("has the saved list and the flag after the restart", async () => {
    await writeFile(file(), config(["spare-box"], { "tailnet-hosts": true }));
    await hub.stop();
    await hub.start();
    expect((await fleet()).configuredMembers).toBeUndefined();
    expect(await read("agents.list")).toHaveProperty("pools");
  }, 60_000);
});
