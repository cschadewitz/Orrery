/**
 * #1768: the first-run fence's restart identity on Windows. The boot environment GUID stayed the
 * same across a real restart (#947), so the fence names Windows' boot counter `BootId` and this
 * installation's `MachineGuid` instead, both read by the first-run addon. Runs on every platform:
 * the native reader is replaced and `process.platform` reads "win32".
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const native = vi.hoisted(() => ({
  bootCount: 4,
  machine: "3f2504e0-4f89-11d3-9a0c-0305e82c3301",
  guid: "a7f989ea-f2e8-11f1-a4dc-9dcaad084c3b",
}));
vi.mock("../src/first-run-windows.js", async (original) => ({
  ...(await original<typeof import("../src/first-run-windows.js")>()),
  windowsStart: () => ({ bootCount: native.bootCount, machine: native.machine }),
  // The boot environment GUID, unchanged across the restart as #947 saw it. Never the identity.
  windowsBoot: () => ({ bootId: native.guid, machine: native.machine }),
}));

const realPlatform = process.platform;
beforeEach(() => {
  native.bootCount = 4;
  native.machine = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
  Object.defineProperty(process, "platform", { value: "win32" });
});
afterEach(() => {
  Object.defineProperty(process, "platform", { value: realPlatform });
});

it("changes on every start of the same installation, and only then", async () => {
  const { fenceBoot } = await import("../src/first-run-fence.js");
  const before = fenceBoot();
  expect(fenceBoot()).toEqual(before);
  native.bootCount = 5;
  const after = fenceBoot();
  expect(after.bootId).not.toBe(before.bootId);
  expect(after.hostHash).toBe(before.hostHash);
  expect(after.kernelDomain).toBe("win32:host");
  expect(after.bootId).not.toBe(native.guid);
});

it("is a version 8 UUID, never the version 1 boot environment GUID recorded before", async () => {
  const { FenceBootSchema, fenceBoot, windowsFenceBootId } = await import("../src/first-run-fence.js");
  const { bootId } = FenceBootSchema.parse(fenceBoot());
  expect(bootId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-8[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  expect(native.guid[14]).toBe("1");
  expect(windowsFenceBootId(native.machine, 4)).toBe(bootId);
});

it("differs between installations with the same boot count", async () => {
  const { fenceBoot } = await import("../src/first-run-fence.js");
  const one = fenceBoot();
  native.machine = "00000000-0000-4000-8000-000000001768";
  const other = fenceBoot();
  expect(other.bootId).not.toBe(one.bootId);
  expect(other.hostHash).not.toBe(one.hostHash);
});

it("tells a pre-#1768 Windows boot record from today's by its format only", async () => {
  const { fenceBoot, legacyWindowsFenceBoot } = await import("../src/first-run-fence.js");
  const now = fenceBoot();
  expect(legacyWindowsFenceBoot(now)).toBe(false);
  expect(legacyWindowsFenceBoot({ ...now, bootId: native.guid })).toBe(true);
  // Linux and macOS boot ids are never Windows records, whatever their version.
  expect(legacyWindowsFenceBoot({ ...now, bootId: native.guid, kernelDomain: "4:4026531840" })).toBe(false);
});
