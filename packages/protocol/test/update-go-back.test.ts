import { readFile } from "node:fs/promises";
import { describe, expect, it } from "vitest";
import {
  APP_STATE_EPOCH,
  BUILD_STORE_EPOCH,
  ownRollbackState,
  ROLLBACK_CONTRACT,
  rollbackCompatible,
  updateGoBackEnabled,
  type RollbackState,
} from "../src/update-go-back.js";

const json = async (path: string) => JSON.parse(await readFile(new URL(path, import.meta.url), "utf8"));
const own: RollbackState = { storeEpoch: "operator-journals-v4", appStateEpoch: APP_STATE_EPOCH, electronMajor: 45 };

describe("update-go-back flag (#995)", () => {
  it("is off unless ORRERY_INCUBATING names it", () => {
    expect(updateGoBackEnabled({ env: {} })).toBe(false);
    expect(updateGoBackEnabled({ env: { ORRERY_EXPERIMENTAL: "update-go-back" } })).toBe(false);
    expect(updateGoBackEnabled({ env: { ORRERY_INCUBATING: "update-go-back" } })).toBe(true);
    expect(updateGoBackEnabled({ env: { ORRERY_INCUBATING: "all" } })).toBe(true);
  });
});

describe("rollback compatibility contract (#995)", () => {
  it("is the block release-compatibility.json carries", async () => {
    const release = await json("../../../release-compatibility.json");
    expect(release.rollback).toEqual(ROLLBACK_CONTRACT);
  });

  it("promises only this build's own state: store epoch, app-state epoch and Electron major", async () => {
    const release = await json("../../../release-compatibility.json");
    const app = await json("../../app/package.json");
    const electronMajor = Number(/(\d+)\./.exec(app.devDependencies.electron)?.[1]);
    expect(electronMajor).toBeGreaterThan(0);
    // Anything else would be a promise about an older format this build cannot check. A release
    // that lists more must replace this test with the evidence that the older version reads it.
    for (const entry of ROLLBACK_CONTRACT.predecessors)
      expect(entry).toEqual({ storeEpoch: release.storeEpoch, appStateEpoch: APP_STATE_EPOCH, electronMajor });
  });

  it("matches a predecessor exactly, never by a single field", () => {
    expect(rollbackCompatible(ROLLBACK_CONTRACT, own)).toBe(true);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, storeEpoch: "operator-journals-v3" })).toBe(false);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, appStateEpoch: "app-state-v0" })).toBe(false);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, electronMajor: 44 })).toBe(false);
  });

  it("refuses an empty contract and anything malformed", () => {
    expect(rollbackCompatible({ version: 1, predecessors: [] }, own)).toBe(false);
    expect(rollbackCompatible({ version: 2, predecessors: [own] } as never, own)).toBe(false);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, extra: true } as never)).toBe(false);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, electronMajor: 45.5 })).toBe(false);
  });
});

describe("own rollback state (#995)", () => {
  it("is this build's store epoch, app-state epoch and the running Electron major", async () => {
    const release = await json("../../../release-compatibility.json");
    expect(BUILD_STORE_EPOCH).toBe(release.storeEpoch);
    expect(ownRollbackState("45.5.0")).toEqual({
      storeEpoch: release.storeEpoch,
      appStateEpoch: APP_STATE_EPOCH,
      electronMajor: 45,
    });
    expect(rollbackCompatible(ROLLBACK_CONTRACT, ownRollbackState("45.5.0")!)).toBe(true);
    expect(ownRollbackState(undefined)).toBeUndefined();
    expect(ownRollbackState("x.y")).toBeUndefined();
  });
});
