/** Person-confirmed settlement after a restart: offered for an earlier boot only, never automatic, fenced, verifiable. */
import { randomUUID } from "node:crypto";
import { execFileSync } from "node:child_process";
import { appendFile, mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { PROTOCOL_VERSION, type HelloResult } from "@orrery/protocol";
import { acquireFirstRunFence, fenceDirectory } from "@orrery/protocol/first-run-fence";
import { firstRunRequiresExplicitContinuationRecovery } from "../../cli/src/first-run-recovery-fence.js";
import type { DaemonClient } from "../src/client/daemon-client.js";
import {
  OWNERSHIP_DIRECTORY,
  REBOOT_SETTLEMENT,
  inspectFirstRunOwnership,
  reserveFirstRunOwnership,
} from "../src/main/first-run/ownership.js";
import { FirstRunRecovery, endPreviousBootSession, previousBootAttempt } from "../src/main/first-run/recovery.js";
import { FirstRunSetup, type FirstRunDeps } from "../src/main/first-run/setup.js";
import { selectFenceDirectory } from "../../protocol/test/fixtures/fence-ports.js";
import { syntheticFirstRunWriter } from "./fixtures/synthetic-first-run-writer.js";

// A restart, as the fence observes it: the same host, a new boot identity.
const restart = vi.hoisted(() => ({ boot: undefined as { bootId?: string; hostHash?: string } | undefined }));
vi.mock("@orrery/protocol/first-run-fence", async (original) => {
  const actual = await original<typeof import("@orrery/protocol/first-run-fence")>();
  return { ...actual, fenceBoot: () => ({ ...actual.fenceBoot(), ...restart.boot }) };
});
const restarted = () => {
  restart.boot = { bootId: randomUUID() };
};

const roots: string[] = [];
afterEach(async () => {
  restart.boot = undefined;
  for (const root of roots.splice(0)) await rm(root, { recursive: true, force: true });
});
/** A prepared selection whose Connect reserves the way Workspace does, with a synthetic authenticated child. */
async function rig() {
  // Under the checkout: the lifetime fence refuses tmpfs volumes.
  const root = await mkdtemp(join(process.cwd(), ".orrery-reboot-test-"));
  roots.push(root);
  const home = join(root, "home"),
    project = join(root, "project"),
    workspace = join(root, "workspace");
  for (const path of [home, project, workspace]) await mkdir(path);
  // Its first-run fence port lies outside kernel autobind (#1088).
  await selectFenceDirectory(workspace, [], { firstRun: true });
  const run = (...args: string[]) => execFileSync("git", ["-C", project, ...args], { stdio: "pipe" });
  run("init", "-b", "prepared");
  run("-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "--no-gpg-sign", "-m", "f");
  const hello: HelloResult = {
    protocol: PROTOCOL_VERSION,
    orreryVersion: "fixture",
    capabilities: ["runs.read", "runs.control", "runs.subscribe"],
    identity: { workspaceId: randomUUID(), instanceId: randomUUID() },
    storeDir: join(workspace, ".orrery"),
    processId: 123,
  };
  const client = {
    hello: vi.fn().mockResolvedValue(hello),
    call: vi.fn().mockResolvedValue({
      target: hello.identity,
      authentication: "credential",
      operations: ["operator.admitRun"],
    }),
    withCapturedAuthentication: () => client,
  };
  const activate = vi.fn();
  const deps: FirstRunDeps = {
    home,
    receiptPath: join(root, "profile", "selection.json"),
    choose: vi.fn<FirstRunDeps["choose"]>().mockResolvedValueOnce(project).mockResolvedValueOnce(workspace),
    current: () => false,
    prepareConnection: vi.fn(async (path: string) => {
      reserveFirstRunOwnership(path);
      return { client: client as unknown as DaemonClient, expectedProcessId: 123, activate, dispose: async () => {} };
    }),
  };
  const setup = new FirstRunSetup(deps);
  const selected = await setup.choose(() => {});
  if (selected.state !== "review") throw new Error("expected review");
  await setup.prepare(selected.review.id, () => {});
  return { workspace, deps, activate, setup };
}
/** The session before the restart: a claimed, attested, attached child that was never seen to exit. */
function lostSession(path: string) {
  const owner = reserveFirstRunOwnership(path);
  syntheticFirstRunWriter(path, 123);
  owner.attach({ url: "http://127.0.0.1:7654", pid: 123, exited: false, stop: async () => {} });
  return inspectFirstRunOwnership(path, true).latest!;
}
const attemptFiles = async (path: string, name = "000001") =>
  (await readdir(join(path, OWNERSHIP_DIRECTORY, name))).sort();

it("offers the previous-boot attempt, settles only on explicit confirmation, and lets startup proceed", async () => {
  const f = await rig();
  const lost = lostSession(f.workspace);
  restarted();
  const offered = await f.setup.status();
  expect(offered).toEqual({ state: "recovery", recovery: { state: "previous-boot", attemptId: lost.reservationId } });
  const before = await attemptFiles(f.workspace);
  // Reading state and ordinary Connect never settle it.
  expect(await new FirstRunSetup(f.deps).status()).toEqual(offered);
  await expect(f.setup.connect(() => {})).rejects.toThrow("reconciliation");
  expect(f.activate).not.toHaveBeenCalled();
  expect(await attemptFiles(f.workspace)).toEqual(before);
  // Confirmation names the attempt that was shown; another id changes nothing.
  await expect(f.setup.endPreviousSession(randomUUID(), () => {})).rejects.toThrow("was not marked ended");
  await expect(
    f.setup.endPreviousSession(lost.reservationId, () => {
      throw new Error("stale caller");
    }),
  ).rejects.toThrow();
  expect(await attemptFiles(f.workspace)).toEqual(before);
  expect(await f.setup.endPreviousSession(lost.reservationId, () => {})).toMatchObject({ state: "prepared" });
  expect(await attemptFiles(f.workspace)).toEqual([...before, REBOOT_SETTLEMENT].sort());
  const settlement = JSON.parse(
    await readFile(join(f.workspace, OWNERSHIP_DIRECTORY, "000001", REBOOT_SETTLEMENT), "utf8"),
  ) as Record<string, unknown>;
  expect(settlement).toMatchObject({
    reason: "person-confirmed-after-reboot",
    observation: "fence-free-after-reboot",
    actor: { kind: "person", surface: "desktop-app" },
  });
  // The journal verifies strictly, and retained continuations stay parked for explicit inspection.
  expect(inspectFirstRunOwnership(f.workspace).latest!.settled).toBe(true);
  expect(firstRunRequiresExplicitContinuationRecovery(f.workspace)).toBe(true);
  expect(await f.setup.status()).toMatchObject({ state: "prepared" });
  await f.setup.connect(() => {});
  expect(f.activate).toHaveBeenCalledOnce();
  expect(inspectFirstRunOwnership(f.workspace, true).latest!.reservationId).not.toBe(lost.reservationId);
});

it("leaves a same-boot attempt on the existing same-boot route", async () => {
  const f = await rig();
  const lost = reserveFirstRunOwnership(f.workspace);
  expect(await f.setup.status()).toMatchObject({ state: "prepared" });
  const { reservationId } = inspectFirstRunOwnership(f.workspace, true).latest!;
  await expect(endPreviousBootSession(f.workspace, reservationId, () => {})).rejects.toThrow("was not marked ended");
  expect(await attemptFiles(f.workspace)).toEqual(["claim.json"]);
  const request = await f.setup.prepareRecovery(() => {});
  expect(request).toMatchObject({ state: "recovery", recovery: { state: "ready" } });
  expect(await f.setup.status()).toEqual(request);
  if (request.state !== "recovery" || request.recovery.state === "previous-boot") throw new Error("expected ready");
  expect(await f.setup.reconcileRecovery(request.recovery.requestId, () => {})).toMatchObject({ state: "prepared" });
  expect(await attemptFiles(f.workspace)).toEqual(["claim.json", "recovery-request.json", "recovery.json"]);
  expect(() => lost.check()).toThrow("reconciliation");
});

it("binds a config edited by hand after a same-boot recovery and a quit before Connect (#1839)", async () => {
  const f = await rig();
  reserveFirstRunOwnership(f.workspace);
  const request = await f.setup.prepareRecovery(() => {});
  if (request.state !== "recovery" || request.recovery.state === "previous-boot") throw new Error("expected ready");
  expect(await f.setup.reconcileRecovery(request.recovery.requestId, () => {})).toMatchObject({ state: "prepared" });
  // The person quits without connecting, then edits the file by hand.
  await appendFile(join(f.workspace, "orrery.config.yaml"), "# edited by hand\n");
  const reopened = new FirstRunSetup(f.deps);
  expect(await reopened.status()).toMatchObject({ state: "selection-required" });
  const review = await reopened.reviewConfiguration(() => {});
  if (review.state !== "configuration-review") throw new Error("expected configuration review");
  expect(await reopened.bindConfiguration(review.review.id, () => {})).toMatchObject({ state: "prepared" });
  expect(await attemptFiles(f.workspace)).toEqual([
    "claim.json",
    "config-rebind-settled-000001.json",
    "recovery-request.json",
    "recovery.json",
  ]);
  // The resolved request still verifies, and the next attempt claims the reviewed bytes.
  expect(inspectFirstRunOwnership(f.workspace, true).latest!.settled).toBe(true);
  expect(() => reserveFirstRunOwnership(f.workspace)).not.toThrow();
});

it("refuses while anything holds the lifetime fence, and writes nothing", async () => {
  const f = await rig();
  const lost = lostSession(f.workspace);
  restarted();
  const before = await attemptFiles(f.workspace);
  const holder = await acquireFirstRunFence(fenceDirectory(f.workspace), () => undefined);
  try {
    await expect(f.setup.endPreviousSession(lost.reservationId, () => {})).rejects.toThrow("was not marked ended");
  } finally {
    await new Promise<void>((resolve) => holder.close(() => resolve()));
  }
  expect(await attemptFiles(f.workspace)).toEqual(before);
  expect(await f.setup.status()).toMatchObject({ recovery: { state: "previous-boot" } });
  expect(await f.setup.endPreviousSession(lost.reservationId, () => {})).toMatchObject({ state: "prepared" });
});

it("refuses another host, a replaced store and an unattested store, and detects later tampering", async () => {
  const f = await rig();
  const lost = lostSession(f.workspace);
  const end = () => endPreviousBootSession(f.workspace, lost.reservationId, () => {});
  // Another host's boot is not a restart of this one: the fence here cannot speak for it.
  restart.boot = { bootId: randomUUID(), hostHash: "0".repeat(64) };
  expect(await f.setup.status()).toMatchObject({ state: "prepared" });
  await expect(end()).rejects.toThrow("was not marked ended");
  restarted();
  // The same store evidence as same-boot recovery: the attested writer's store, never a replacement.
  await rename(join(f.workspace, ".orrery"), join(f.workspace, "retained-store"));
  await mkdir(join(f.workspace, ".orrery"));
  await expect(end()).rejects.toThrow("was not marked ended");
  expect(await attemptFiles(f.workspace)).not.toContain(REBOOT_SETTLEMENT);
  const fresh = await rig();
  restart.boot = undefined;
  const claimOnly = reserveFirstRunOwnership(fresh.workspace);
  await mkdir(join(fresh.workspace, ".orrery"));
  restarted();
  const { reservationId } = inspectFirstRunOwnership(fresh.workspace, true).latest!;
  // A store created after the claim without writer attestation stays uncertain.
  await expect(endPreviousBootSession(fresh.workspace, reservationId, () => {})).rejects.toThrow("not marked ended");
  await rm(join(fresh.workspace, ".orrery"), { recursive: true });
  await endPreviousBootSession(fresh.workspace, reservationId, () => {});
  expect(() => claimOnly.check()).toThrow("reconciliation");
  const file = join(fresh.workspace, OWNERSHIP_DIRECTORY, "000001", REBOOT_SETTLEMENT);
  const original = await readFile(file, "utf8");
  const value = JSON.parse(original) as { boot: Record<string, unknown>; actor: { uid: string } };
  const claim = JSON.parse(
    await readFile(join(fresh.workspace, OWNERSHIP_DIRECTORY, "000001", "claim.json"), "utf8"),
  ) as { boot: Record<string, unknown> };
  for (const tampered of [
    { ...value, boot: claim.boot },
    { ...value, actor: { ...value.actor, uid: `${value.actor.uid}1` } },
    { ...value, reason: "automatic" },
  ]) {
    await writeFile(file, JSON.stringify(tampered) + "\n");
    expect(() => inspectFirstRunOwnership(fresh.workspace)).toThrow("reconciliation");
  }
  await writeFile(file, original);
  expect(() => inspectFirstRunOwnership(fresh.workspace)).not.toThrow();
  // Nothing may be added to an attempt after it was confirmed ended.
  await writeFile(join(fresh.workspace, OWNERSHIP_DIRECTORY, "000001", "child.json"), "{}\n");
  expect(() => inspectFirstRunOwnership(fresh.workspace)).toThrow("reconciliation");
});

it("settles a previous-boot attempt whose same-boot recovery request was left pending", async () => {
  const f = await rig();
  lostSession(f.workspace);
  const request = new FirstRunRecovery(f.workspace).prepare(() => {});
  restarted();
  // That request needed the earlier boot's fence and can no longer be reconciled.
  await expect(new FirstRunRecovery(f.workspace).reconcile(request.requestId, () => {})).rejects.toThrow();
  const offered = await f.setup.status();
  if (offered.state !== "recovery" || offered.recovery.state !== "previous-boot") throw new Error("expected offer");
  await f.setup.endPreviousSession(offered.recovery.attemptId, () => {});
  expect(inspectFirstRunOwnership(f.workspace).latest!.settled).toBe(true);
  expect(() => reserveFirstRunOwnership(f.workspace)).not.toThrow();
});

// #1768: a Windows claim recorded before the fence named boots by `BootId` carries the boot
// environment GUID (version 1), which a restart does not change. After an update its identity
// differs from today's only in format, which is no evidence of a restart.
const LEGACY_WINDOWS_BOOT = { bootId: "e0598738-f328-11f1-8028-dfa4d74c2a2b", kernelDomain: "win32:host" };
const WINDOWS_BOOT_NOW = { bootId: "c80bbac0-3b39-8d17-a0b6-bdc463600c4b", kernelDomain: "win32:host" };

it("never offers a pre-#1768 Windows claim as a previous boot's, and recovers it on the fenced route", async () => {
  const f = await rig();
  // The session the earlier build left, on this boot, its writer gone.
  restart.boot = LEGACY_WINDOWS_BOOT;
  const lost = lostSession(f.workspace);
  // The updated build opens the workspace straight away, on the same boot.
  restart.boot = WINDOWS_BOOT_NOW;
  expect(await f.setup.status()).toMatchObject({ state: "prepared" });
  const before = await attemptFiles(f.workspace);
  await expect(endPreviousBootSession(f.workspace, lost.reservationId, () => {})).rejects.toThrow(
    "was not marked ended",
  );
  expect(await attemptFiles(f.workspace)).toEqual(before);
  // The supported route: explicit recovery under the held fence, which says the boot is unknown.
  const request = await f.setup.prepareRecovery(() => {});
  expect(request).toMatchObject({ state: "recovery", recovery: { state: "ready" } });
  if (request.state !== "recovery" || request.recovery.state === "previous-boot") throw new Error("expected ready");
  const pending = JSON.parse(
    await readFile(join(f.workspace, OWNERSHIP_DIRECTORY, "000001", "recovery-request.json"), "utf8"),
  ) as { authority: string };
  expect(pending.authority).toBe("explicit-fence-boot-unknown");
  // While anything holds the fence it refuses to settle, and writes nothing.
  const holder = await acquireFirstRunFence(fenceDirectory(f.workspace), () => undefined);
  try {
    expect(await f.setup.reconcileRecovery(request.recovery.requestId, () => {})).toMatchObject({
      state: "recovery",
      recovery: { state: "unknown-writer" },
    });
  } finally {
    await new Promise<void>((resolve) => holder.close(() => resolve()));
  }
  expect(await attemptFiles(f.workspace)).toEqual([...before, "recovery-request.json"].sort());
  expect(await f.setup.reconcileRecovery(request.recovery.requestId, () => {})).toMatchObject({ state: "prepared" });
  expect(await attemptFiles(f.workspace)).toEqual([...before, "recovery-request.json", "recovery.json"].sort());
  expect(await attemptFiles(f.workspace)).not.toContain(REBOOT_SETTLEMENT);
  expect(inspectFirstRunOwnership(f.workspace).latest!.settled).toBe(true);
  await f.setup.connect(() => {});
  expect(f.activate).toHaveBeenCalledOnce();
});

it("refuses a boot-unknown request for a claim that names a comparable boot, and any restart for a pre-#1768 claim", async () => {
  const f = await rig();
  restart.boot = WINDOWS_BOOT_NOW;
  lostSession(f.workspace);
  const request = new FirstRunRecovery(f.workspace).prepare(() => {});
  if (request.state !== "ready") throw new Error("expected ready");
  const path = join(f.workspace, OWNERSHIP_DIRECTORY, "000001", "recovery-request.json");
  const value = JSON.parse(await readFile(path, "utf8")) as Record<string, unknown>;
  expect(value.authority).toBe("explicit-same-boot-fence");
  await writeFile(path, JSON.stringify({ ...value, authority: "explicit-fence-boot-unknown" }) + "\n");
  expect(() => inspectFirstRunOwnership(f.workspace, true)).toThrow("reconciliation");
  await writeFile(path, JSON.stringify(value) + "\n");

  // Even with a fresh identity in the old format, a pre-#1768 claim is never offered as a restart.
  const fresh = await rig();
  restart.boot = LEGACY_WINDOWS_BOOT;
  const lost = reserveFirstRunOwnership(fresh.workspace);
  const { reservationId } = inspectFirstRunOwnership(fresh.workspace, true).latest!;
  for (const now of [WINDOWS_BOOT_NOW, { ...LEGACY_WINDOWS_BOOT, bootId: randomUUID().replace(/^(.{14})./, "$11") }]) {
    restart.boot = now;
    expect(previousBootAttempt(fresh.workspace)).toBeUndefined();
    await expect(endPreviousBootSession(fresh.workspace, reservationId, () => {})).rejects.toThrow("not marked ended");
  }
  expect(await attemptFiles(fresh.workspace)).toEqual(["claim.json"]);
  expect(() => lost.check()).not.toThrow();
});

it("finishes a pre-#1768 Windows claim whose recovery request the earlier build already wrote", async () => {
  const f = await rig();
  restart.boot = LEGACY_WINDOWS_BOOT;
  const lost = lostSession(f.workspace);
  // The earlier build asked for same-boot recovery, then stopped (the update) before settling.
  const request = new FirstRunRecovery(f.workspace).prepare(() => {});
  if (request.state !== "ready") throw new Error("expected ready");
  const path = join(f.workspace, OWNERSHIP_DIRECTORY, "000001", "recovery-request.json");
  const value = JSON.parse(await readFile(path, "utf8")) as Record<string, unknown>;
  await writeFile(path, JSON.stringify({ ...value, authority: "explicit-same-boot-fence" }) + "\n");
  // The updated build, same boot: the pending request is what it offers, never a restart.
  restart.boot = WINDOWS_BOOT_NOW;
  expect(await f.setup.status()).toEqual({
    state: "recovery",
    recovery: { state: "ready", requestId: request.requestId },
  });
  await expect(endPreviousBootSession(f.workspace, lost.reservationId, () => {})).rejects.toThrow("not marked ended");
  const before = await attemptFiles(f.workspace);
  const holder = await acquireFirstRunFence(fenceDirectory(f.workspace), () => undefined);
  try {
    expect(await f.setup.reconcileRecovery(request.requestId, () => {})).toMatchObject({
      recovery: { state: "unknown-writer" },
    });
  } finally {
    await new Promise<void>((resolve) => holder.close(() => resolve()));
  }
  expect(await attemptFiles(f.workspace)).toEqual(before);
  expect(await f.setup.reconcileRecovery(request.requestId, () => {})).toMatchObject({ state: "prepared" });
  expect(await attemptFiles(f.workspace)).toEqual([...before, "recovery.json"].sort());
  expect(inspectFirstRunOwnership(f.workspace).latest!.settled).toBe(true);
});

it("keeps current-format claims to the exact boot on the same-boot route", async () => {
  const f = await rig();
  restart.boot = WINDOWS_BOOT_NOW;
  lostSession(f.workspace);
  const request = new FirstRunRecovery(f.workspace).prepare(() => {});
  if (request.state !== "ready") throw new Error("expected ready");
  // Another current-format boot of this host: same-boot recovery refuses, as before #1768.
  restart.boot = { ...WINDOWS_BOOT_NOW, bootId: "c80bbac0-3b39-8d17-a0b6-bdc463600c4c" };
  const before = await attemptFiles(f.workspace);
  await expect(f.setup.reconcileRecovery(request.requestId, () => {})).rejects.toThrow();
  expect(await attemptFiles(f.workspace)).toEqual(before);
});
