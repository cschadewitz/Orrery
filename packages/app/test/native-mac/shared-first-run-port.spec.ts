/**
 * The packaged Mac app starting in a workspace whose first-run port is one of its own update ports
 * (#2698), beside the same story in a workspace where they differ. Only a packaged Mac app holds
 * both locks. README.md next to this file says what this proves and what it does not.
 */
import { test, expect } from "@playwright/test";
import { mkdtemp, readFile, realpath } from "node:fs/promises";
import { join } from "node:path";
import { fenceDirectory, fenceHash, fencePort, observeFirstRunFence } from "@orrery/protocol/first-run-fence";
import { updateAdmissionOpen } from "@orrery/protocol/update-window";
import {
  fencePorts,
  selectFenceDirectory,
  selectOverlappingDirectory,
} from "../../../protocol/test/fixtures/fence-ports.js";
import {
  connected,
  disposableWorkspace,
  firstRunSetup,
  launchSample,
  openLaunchWork,
  runs,
} from "../native-linux/flows.js";
import {
  daemonOf,
  endSession,
  killAll,
  launchInstalled,
  listeningOn,
  noneLeft,
  quit,
  startSession,
  type Launched,
  type MacSession,
} from "./app.js";

let session: MacSession | undefined;
let open: Launched | undefined;

test.beforeEach(async () => {
  await noneLeft(0);
  session = await startSession();
});

test.afterEach(async () => {
  const info = test.info();
  if (info.status !== info.expectedStatus) {
    const shot = await open?.page.screenshot({ timeout: 10_000 }).catch(() => undefined);
    if (shot) await info.attach("orrery-window", { body: shot, contentType: "image/png" });
  }
  await killAll();
  await endSession(session);
  open = session = undefined;
});

for (const shared of [true, false])
  test(`sets up, runs work and reopens when the first-run port ${shared ? "is the first update port" : "is not an update port"}`, async () => {
    const chosen = await disposableWorkspace(session!.root, session!.env);
    chosen.workspace = await realpath(chosen.workspace);
    if (shared) chosen.workspace = await selectOverlappingDirectory(chosen.workspace, "first");
    else await selectFenceDirectory(chosen.workspace, [], { updateWindow: true, firstRun: true });
    const identity = fenceDirectory(chosen.workspace);
    const firstRun = fencePort(identity);
    const slots = fencePorts(identity);
    expect(slots.indexOf(firstRun)).toBe(shared ? 0 : -1);
    const attempt = join(chosen.workspace, ".orrery-first-run-ownership/000001");
    const record = async (name: string) => readFile(join(attempt, name), "utf8");

    /** The app's own daemon holds the first-run lock as its recorded writer, and another update port. */
    const holdsBoth = async (pid: number, writer?: string) => {
      const daemon = await daemonOf(pid);
      const ports = (await listeningOn(daemon.pid)).map((url) => Number(new URL(url).port));
      expect(ports).toContain(firstRun);
      expect(ports.filter((port) => port !== firstRun && slots.includes(port))).toHaveLength(1);
      const observed = await observeFirstRunFence(identity);
      expect(observed).toMatch(/^[a-f0-9]{64}$/);
      if (writer) expect(observed).toBe(fenceHash(writer.trim()));
      expect(updateAdmissionOpen(chosen.workspace)).toBe(true);
      return { pid: daemon.pid, ports };
    };

    const profile = await mkdtemp(join(session!.root, "profile-"));
    open = await launchInstalled(session!, profile);
    await firstRunSetup(open.app, open.page, chosen, "No agent yet");
    const claim = await record("claim.json");
    const writer = await record("writer.json");
    const first = await holdsBoth(open.pid, writer);
    await openLaunchWork(open.page);
    await launchSample(open.page);
    await expect
      .poll(async () => (await runs(open!.page)).map(({ status }) => status), { timeout: 90_000 })
      .toEqual(["succeeded"]);
    const before = await runs(open.page);
    await quit(open.pid);

    // The next start takes both locks again, over the records and the run the first one left.
    open = await launchInstalled(session!, profile);
    await connected(open.page);
    const second = await holdsBoth(open.pid);
    expect((await runs(open.page)).map(({ id, status }) => ({ id, status }))).toEqual(
      before.map(({ id, status }) => ({ id, status })),
    );
    expect(await record("claim.json")).toBe(claim);
    expect(await record("writer.json")).toBe(writer);
    await test.info().attach("ports.json", {
      body: JSON.stringify({ shared, firstRun, slots, first, second }, null, 2),
      contentType: "application/json",
    });
    await quit(open.pid);
  });
