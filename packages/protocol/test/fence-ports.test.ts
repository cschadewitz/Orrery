/** The fixture-side guard against kernel-fence port collisions under parallel workers (#807, #819, #1088). */
import { cp, mkdir, mkdtemp, readdir, rm, writeFile, readFile } from "node:fs/promises";
import { createServer, connect, type AddressInfo } from "node:net";
import { join } from "node:path";
import { afterEach, expect, it } from "vitest";
import { fenceDirectory, fencePort } from "@orrery/protocol/first-run-fence";
import {
  autobindRange,
  claimFencePorts,
  clearOfAutobind,
  copyToFenceDirectory,
  fencePorts,
  fencesOverlap,
  heldPorts,
  selectFenceDirectory,
} from "./fixtures/fence-ports.js";

const bases: string[] = [];
afterEach(async () => {
  for (const base of bases.splice(0)) await rm(base, { recursive: true, force: true });
});
const base = async () => {
  const path = await mkdtemp(join(process.cwd(), "orrery-fence-ports-"));
  bases.push(path);
  return path;
};
const linuxIt = it.skipIf(process.platform !== "linux");

linuxIt("an outgoing loopback connection takes its local port from the autobind range", async () => {
  // The failure mode itself: any worker's client socket can sit on a hashed fence slot there.
  const server = createServer((socket) => socket.end());
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const client = connect((server.address() as AddressInfo).port, "127.0.0.1");
    await new Promise<void>((resolve, reject) => client.once("connect", resolve).once("error", reject));
    const [low, high] = autobindRange();
    expect(client.localPort).toBeGreaterThanOrEqual(low);
    expect(client.localPort).toBeLessThanOrEqual(high);
    client.destroy();
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

it("most hashed fence slots overlap Linux's default autobind range, so unselected fixtures can collide", () => {
  // An explicit fixture range (the Linux default), not the runner's sysctl: hosts may differ.
  const [low, high] = [32768, 60999];
  // Slot ranges start at 20000 + 8k for k < 5000: count those touching [low, high].
  let overlapping = 0;
  for (let k = 0; k < 5000; k++) {
    const start = 20000 + 8 * k;
    if (start + 7 >= low && start <= high) overlapping++;
  }
  expect(overlapping / 5000).toBeGreaterThan(0.5);
});

it("selects an empty directory whose slots, under every alias, avoid the autobind range", async () => {
  const root = await base();
  const path = join(root, "home", "Orrery");
  await mkdir(path, { recursive: true, mode: 0o700 });
  const alias = join(root, "renamed", "Orrery");
  await selectFenceDirectory(path, [alias]);
  const identity = fenceDirectory(path);
  expect(clearOfAutobind(identity, [path, alias])).toBe(true);
  const [low, high] = autobindRange();
  for (const port of [...fencePorts(identity), ...fencePorts({ ...identity, path: alias })])
    expect(port < low || port > high).toBe(true);
  // Rejected directories never outlive selection.
  expect(await readdir(join(root, "home"))).toEqual(["Orrery"]);
});

it("selects a workspace whose first-run fence port, and on request its update-window slots, avoid autobind", async () => {
  const root = await base();
  const [low, high] = autobindRange();
  const clear = (port: number) => port < low || port > high;
  const workspace = join(root, "workspace");
  await mkdir(workspace, { mode: 0o700 });
  await selectFenceDirectory(workspace, [], { firstRun: true });
  expect(clear(fencePort(fenceDirectory(workspace)))).toBe(true);
  const both = join(root, "both");
  await mkdir(both, { mode: 0o700 });
  await selectFenceDirectory(both, [], { updateWindow: true, firstRun: true });
  const identity = fenceDirectory(both);
  expect([fencePort(identity), ...fencePorts(identity)].every(clear)).toBe(true);
  expect(clearOfAutobind(identity, [both], { updateWindow: true, firstRun: true })).toBe(true);
  expect((await readdir(root)).sort()).toEqual(["both", "workspace"]);
});

it("copies a directory to a new inode clear of the autobind range, keeping its bytes", async () => {
  const root = await base();
  const source = join(root, "before");
  await mkdir(source, { mode: 0o700 });
  await writeFile(join(source, "window.json"), '{"version":1}', { mode: 0o600 });
  const path = join(root, "control");
  await copyToFenceDirectory(source, path, (from, to) => cp(from, to, { recursive: true }));
  expect(clearOfAutobind(fenceDirectory(path))).toBe(true);
  expect(fenceDirectory(path).ino).not.toBe(fenceDirectory(source).ino);
  expect(await readFile(join(path, "window.json"), "utf8")).toBe('{"version":1}');
  expect((await readdir(root)).sort()).toEqual(["before", "control"]);
});

it("sees a fence port another fixture already listens on, so selection passes it over", async () => {
  // Fixture fences are held for the life of their worker, and every selected fixture lands in
  // the same ports below autobind: clear of autobind alone let a second worker's fixture hash
  // onto a port the first still held, and its fence failed with EADDRINUSE.
  const root = await base();
  const workspace = join(root, "workspace");
  await mkdir(workspace, { mode: 0o700 });
  await selectFenceDirectory(workspace, [], { firstRun: true });
  const identity = fenceDirectory(workspace);
  const port = fencePort(identity);
  // Free once selected, and taken as soon as another fixture's fence listens there.
  expect(await heldPorts(identity, [workspace], { firstRun: true })).toEqual([]);
  const other = createServer();
  await new Promise<void>((resolve) => other.listen({ host: "127.0.0.1", port, exclusive: true }, resolve));
  try {
    expect(await heldPorts(identity, [workspace], { firstRun: true })).toEqual([port]);
  } finally {
    await new Promise<void>((resolve) => other.close(() => resolve()));
  }
});

it("never selects ports an earlier selection in this process chose", async () => {
  // Two fixtures selected before either binds: the second must not take the first's port.
  const root = await base();
  const workspace = join(root, "workspace");
  await mkdir(workspace, { mode: 0o700 });
  await selectFenceDirectory(workspace, [], { firstRun: true });
  const first = fencePort(fenceDirectory(workspace));
  // Selecting the very same directory again cannot keep its identity: its port is chosen.
  await selectFenceDirectory(workspace, [], { firstRun: true });
  expect(fencePort(fenceDirectory(workspace))).not.toBe(first);
});

it("gives one port to only one of two selections that overlap in this process", async () => {
  // Both claims pass the probe before either claims: the claim must check again after it, not
  // trust its first look. (Two real probes of one port can exclude each other by chance; this
  // probe lets both through, as probes of different port sets sharing one port would.)
  const root = await base();
  const workspace = join(root, "workspace");
  await mkdir(workspace, { mode: 0o700 });
  const identity = fenceDirectory(workspace);
  const fences = { firstRun: true } as const;
  let arrived = 0;
  let release: () => void = () => undefined;
  const bothProbing = new Promise<void>((resolve) => (release = resolve));
  const free = async () => {
    if (++arrived === 2) release();
    await bothProbing;
    return true;
  };
  // Views of one inode under different paths hash to different ports: take one clear of
  // autobind whose port no earlier test in this process claimed. The first clear one is claimed
  // here beforehand, so the loop always passes over a claimed candidate once.
  let first = 0;
  while (!clearOfAutobind({ ...identity, path: join(root, `candidate-${first}`) }, undefined, fences)) first++;
  const taken = { ...identity, path: join(root, `candidate-${first}`) };
  await claimFencePorts(taken, [taken.path], fences, async () => true);
  let skipped = 0;
  for (let n = 0; n < 256; n++) {
    const at = { ...identity, path: join(root, `candidate-${n}`) };
    if (!clearOfAutobind(at, [at.path], fences)) continue;
    arrived = 0;
    // Both look at the claimed set synchronously, before any await: either both reach the
    // probe, or both refuse at once because an earlier test in this process claimed the port.
    const claims = await Promise.all([
      claimFencePorts(at, [at.path], fences, free),
      claimFencePorts(at, [at.path], fences, free),
    ]);
    if (arrived < 2) {
      expect(claims).toEqual([false, false]);
      skipped++;
      continue;
    }
    expect(skipped).toBeGreaterThan(0);
    expect(claims.filter(Boolean)).toHaveLength(1);
    return;
  }
  throw new Error("no unclaimed identity clear of autobind");
});

it("never selects a workspace whose first-run port is one of its own update-window slots", async () => {
  // An update holds the workspace's slots while the daemon it starts takes the first-run port, so
  // such a workspace refuses that daemon every time, with no other process involved.
  const root = await base();
  const real = fenceDirectory(root);
  const both = { updateWindow: true, firstRun: true };
  const free = () => Promise.resolve(true);
  // About 1 in 15,000 identities overlaps clear of autobind.
  for (let ino = 1; ino <= 300_000; ino++) {
    const identity = { ...real, ino: String(ino) };
    if (!fencesOverlap(identity) || !clearOfAutobind(identity, [root], both)) continue;
    const selected = await claimFencePorts(identity, [root], both, free);
    // Claiming the slots alone covers the same eight ports, so it succeeds only if no earlier
    // selection held any of them: then the refusal above came from the overlap and nothing else.
    if (!(await claimFencePorts(identity, [root], { updateWindow: true }, free)) && !selected) continue;
    expect(selected).toBe(false);
    return;
  }
  throw new Error("no unclaimed overlapping identity clear of autobind");
}, 30_000);
