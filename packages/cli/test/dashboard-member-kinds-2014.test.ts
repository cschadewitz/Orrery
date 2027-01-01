/**
 * #2014: the two rows of the hub's matrix that need a member unlike this build's own over plain
 * ssh. Each hub and member is a real daemon in its own process, and each member is reached through
 * a throwaway loopback sshd and enrolled with `orrery remote enroll <id> --dashboard`, as in
 * `dashboard-two-daemons-2014.test.ts`.
 *
 * - **Bound to a tailnet node.** The hub runs with the `tailnet-hosts` flag, and the Tailscale CLI
 *   it asks is a stand-in that prints a status file: the hub process is the compiled CLI, started
 *   by a small script that first points `TAILSCALE_CLI` at the stand-in. One member's typed host
 *   does not resolve, so it is reached only by its node's address. The other's typed host would
 *   reach it, so a hub that fell back to the typed host once the node is gone would show it.
 * - **An earlier release.** The member is the published 0.10.0 server bundle, run by the Node it
 *   carries, daemon and CLI both. `ORRERY_OLDER_SERVER_BUNDLE` names the unpacked bundle; the row
 *   is skipped without it, and the two-daemons job downloads it and checks its digest.
 *
 * Not here: a real tailnet or Tailscale client, a second machine, and any release but that one.
 *
 * The hub is asked for `dashboard.fleet` with its owner credential. Nobody watches the fleet, so
 * each member is read once when the hub starts and a refused one again on its backoff.
 *
 * Skipped where sshd is not installed, unless `ORRERY_REQUIRE_SSHD=1`. Needs `pnpm run build`.
 */
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir, userInfo } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  CLIENT_PROTOCOL,
  PROTOCOL_VERSION,
  type DashboardFleetData,
  type DashboardFleetMember,
} from "@orrery/protocol";
import { HUB_BACKOFF_MAX_MS, HUB_READ_DEADLINE_MS } from "@orrery/daemon";
import {
  CLI_ENTRY,
  loopbackSshd,
  startTestDaemon,
  type LoopbackSshd,
  type TestDaemon,
} from "@orrery/testing/two-daemons";

const FLAG = "daemon-dashboard";
const HUB_FLAGS = `${FLAG},tailnet-hosts`;
/** A member the hub refused is shown again within the longest backoff and one read. */
const BOUND_MS = HUB_BACKOFF_MAX_MS + HUB_READ_DEADLINE_MS;
/** The published server bundle, unpacked. */
const OLDER = process.env.ORRERY_OLDER_SERVER_BUNDLE;

let bin: string;
let sshd: LoopbackSshd | undefined;

/** An executable `sh` script in the test's own directory. */
const script = (name: string, body: string) => {
  const path = join(bin, name);
  writeFileSync(path, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  return path;
};

beforeAll(async () => {
  bin = await mkdtemp(join(tmpdir(), "orrery-2014-kinds-"));
  // The fixture key runs what the client asked for, as a login shell would: the member's CLI.
  sshd = await loopbackSshd({
    forcedCommand: script("shell", '[ -n "$SSH_ORIGINAL_COMMAND" ] || exit 0\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"'),
  });
}, 60_000);

afterAll(async () => {
  await sshd?.close();
  if (bin) await rm(bin, { recursive: true, force: true });
});

/** A remote for `member`, reached through the fixture's sshd at the host typed for it. */
const remote = (id: string, member: TestDaemon, serverCommand: string, over: Record<string, unknown> = {}) => ({
  id,
  destination: `${userInfo().username}@127.0.0.1`,
  sshPort: sshd!.port,
  identityFile: sshd!.identity,
  remotePort: member.port,
  serverCommand,
  serverConfig: join(member.dir, "orrery.config.yaml"),
  ...over,
});

const hubConfig = (remotes: readonly { id: string }[]) =>
  JSON.stringify({
    version: 1,
    workflows: [],
    templates: [],
    remotes,
    dashboard: { members: remotes.map((r) => r.id) },
  });

/** Enroll member `id` with the hub's own CLI. */
function enroll(hub: TestDaemon, id: string, entry: string, flags: string): void {
  const out = spawnSync(
    process.execPath,
    [entry, "remote", "enroll", id, "--dashboard", "--json", "--host-key", sshd!.hostKeyFingerprint],
    { cwd: hub.dir, encoding: "utf8", env: { ...process.env, ORRERY_EXPERIMENTAL: flags } },
  );
  expect(out.status, out.stderr).toBe(0);
}

async function fleetOf(hub: TestDaemon): Promise<DashboardFleetData> {
  const answer = await hub.call("dashboard.fleet", {});
  if (!answer.ok) throw new Error(`dashboard.fleet: ${answer.error.code}: ${answer.error.message}`);
  return (answer.result as { data: DashboardFleetData }).data;
}

/** The fleet once `test` holds for every member. Asked slower than the dashboard's read limit, so a failure shows it. */
async function settled(hub: TestDaemon, test: (member: DashboardFleetMember) => boolean) {
  let last: DashboardFleetMember[] = [];
  await expect
    .poll(async () => (last = (await fleetOf(hub)).members).every(test) || last, { timeout: BOUND_MS, interval: 1_000 })
    .toBe(true);
  return new Map(last.map((member) => [member.id, member]));
}

describe("members bound to a tailnet node, with a stand-in Tailscale client (#2014)", () => {
  let member: TestDaemon | undefined;
  let hub: TestDaemon | undefined;
  afterAll(async () => {
    await hub?.close();
    await member?.close();
  });

  it("reads them at their node's address, and never at the typed host once the node is gone", async (ctx) => {
    if (!sshd) return ctx.skip();
    const status = join(bin, "tailscale-status.json");
    const nodes = (...ids: string[]) =>
      writeFileSync(
        status,
        JSON.stringify({
          BackendState: "Running",
          Self: { ID: "nSelf", DNSName: "hub.example.ts.net." },
          Peer: Object.fromEntries(
            ids.map((id) => [
              `nodekey:${id}`,
              {
                ID: id,
                DNSName: `${id.toLowerCase()}.example.ts.net.`,
                OS: "linux",
                Online: true,
                TailscaleIPs: ["127.0.0.1"],
              },
            ]),
          ),
        }),
      );
    const asked = join(bin, "tailscale-asked");
    const tailscale = script("tailscale", `echo "$*" >> '${asked}'\nexec cat '${status}'`);
    // The compiled CLI, with the stand-in at the fixed place it looks for the Tailscale client.
    await mkdir(join(bin, "hub"));
    writeFileSync(join(bin, "hub", "package.json"), '{"type":"module"}');
    const entry = join(bin, "hub", "main.js");
    const tailnet = join(dirname(CLI_ENTRY), "../../protocol/dist/tailnet.js");
    writeFileSync(
      entry,
      `const { TAILSCALE_CLI } = await import(${JSON.stringify(pathToFileURL(tailnet).href)});
TAILSCALE_CLI[process.platform] = ${JSON.stringify(tailscale)};
await import(${JSON.stringify(pathToFileURL(CLI_ENTRY).href)});
`,
    );
    const serverCommand = script(
      "orrery",
      `ORRERY_EXPERIMENTAL=${FLAG} exec '${process.execPath}' '${CLI_ENTRY}' "$@"`,
    );
    nodes("nByNode", "nByBoth");
    member = await startTestDaemon({ name: "tailnet-member", env: { ORRERY_EXPERIMENTAL: FLAG } });
    hub = await startTestDaemon({
      name: "tailnet-hub",
      entry,
      // `TMPDIR`: the Rust hub asks a program at the client's fixed path, which finds this stand-in there.
      env: { ORRERY_EXPERIMENTAL: HUB_FLAGS, TMPDIR: tmpdir() },
      config: hubConfig([
        remote("by-node", member, serverCommand, {
          destination: `${userInfo().username}@typed-host.invalid`,
          tailnet: { node: "nByNode" },
        }),
        remote("by-both", member, serverCommand, { tailnet: { node: "nByBoth" } }),
      ]),
    });
    for (const id of ["by-node", "by-both"]) enroll(hub, id, entry, HUB_FLAGS);
    const read = await settled(hub, (m) => m.state === "current");
    for (const id of ["by-node", "by-both"]) expect(read.get(id)).toMatchObject({ link: "tailnet", state: "current" });
    expect(new Set(readFileSync(asked, "utf8").trim().split("\n"))).toEqual(new Set(["status --json"]));

    // Both nodes leave the tailnet. The member still listens where `by-both` was typed.
    await hub.stop();
    nodes();
    await hub.start();
    const gone = await settled(hub, (m) => m.reason !== "not-read-yet");
    for (const id of ["by-node", "by-both"]) {
      expect(gone.get(id)).toMatchObject({ link: "tailnet", state: "never", reason: "unreachable" });
      expect(gone.get(id)!.overview).toBeUndefined();
    }

    // The control: the same member, link and credential, once the nodes are back.
    nodes("nByNode", "nByBoth");
    await settled(hub, (m) => m.state === "current");

    // The saved list changes under the running hub: it says so, and reads what it read (#2331).
    expect(await fleetOf(hub)).not.toHaveProperty("configuredMembers");
    const file = join(hub.dir, "orrery.config.yaml");
    const saved = JSON.parse(readFileSync(file, "utf8")) as { dashboard: { members: string[] } };
    writeFileSync(file, JSON.stringify({ ...saved, dashboard: { members: ["by-node"] } }));
    await expect.poll(async () => (await fleetOf(hub!)).configuredMembers, { timeout: 15_000 }).toEqual(["by-node"]);
    expect((await fleetOf(hub)).members.map((m) => m.id)).toEqual(["by-node", "by-both"]);
  }, 240_000);
});

describe.skipIf(!OLDER)("a member on an earlier release (#2014)", () => {
  let member: TestDaemon | undefined;
  let hub: TestDaemon | undefined;
  afterAll(async () => {
    await hub?.close();
    await member?.close();
  });

  it("reads a published 0.10.0 daemon, names its release, and relays its rows", async (ctx) => {
    if (!sshd) return ctx.skip();
    const node = join(OLDER!, "runtime/bin/node");
    const entry = join(OLDER!, "orrery-daemon.mjs");
    member = await startTestDaemon({
      name: "older-member",
      executable: node,
      entry,
      env: { ORRERY_EXPERIMENTAL: FLAG },
    });
    const hello = (await member.call("hello", { client: "test", protocol: CLIENT_PROTOCOL })) as {
      result: { orreryVersion: string; protocol: { major: number; minor: number } };
    };
    expect(hello.result.orreryVersion).toBe("0.10.0");
    expect(hello.result.protocol.minor).toBeLessThan(PROTOCOL_VERSION.minor);
    const serverCommand = script("orrery-0.10.0", `ORRERY_EXPERIMENTAL=${FLAG} exec '${node}' '${entry}' "$@"`);
    hub = await startTestDaemon({
      name: "older-hub",
      env: { ORRERY_EXPERIMENTAL: FLAG },
      config: hubConfig([remote("older-box", member, serverCommand)]),
    });
    enroll(hub, "older-box", CLI_ENTRY, FLAG);
    const read = (await settled(hub, (m) => m.state === "current")).get("older-box")!;
    expect(read).toMatchObject({ link: "ssh", release: "0.10.0" });
    expect(read.overview?.data.runs).toMatchObject({ state: "ok", value: { total: 0 } });
    for (const method of ["dashboard.runs", "dashboard.attention", "dashboard.agents"])
      expect(await hub.call(method, { daemon: "older-box" }), method).toMatchObject({
        ok: true,
        result: { member: { id: "older-box", state: "current" } },
      });
  }, 180_000);
});
