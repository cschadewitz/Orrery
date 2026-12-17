/**
 * The app relay's per-remote switch (#1903, part 2): off by default, kept by the remote's verified
 * workspace id, failing closed on a file it cannot read.
 */
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { RelaySwitches } from "../src/main/coordinator-relay-switch.js";

const REMOTE = "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";

describe("the relay switch (#1903)", () => {
  it("is off for every remote until turned on, and kept per verified workspace id", () => {
    const file = join(mkdtempSync(join(tmpdir(), "relay-switch-")), "nested", "coordinator-relay.json");
    const switches = new RelaySwitches({ file, now: () => new Date("2026-12-12T00:00:00Z") });
    expect(switches.isOn(REMOTE)).toBe(false);
    expect(switches.isOn(undefined)).toBe(false);
    let told = 0;
    const stop = switches.onChange(() => told++);
    switches.set(REMOTE.toUpperCase(), true, "build-box");
    expect(switches.isOn(REMOTE)).toBe(true);
    expect(switches.isOn("5c1d2e3f-4a5b-4c6d-8e7f-9a0b1c2d3e4f")).toBe(false);
    // Kept across a restart of the app.
    expect(new RelaySwitches({ file }).isOn(REMOTE)).toBe(true);
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual({
      version: 1,
      on: { [REMOTE]: { name: "build-box", since: "2026-12-12T00:00:00.000Z" } },
    });
    switches.set(REMOTE, false);
    expect(switches.isOn(REMOTE)).toBe(false);
    expect(told).toBe(2);
    stop();
    switches.set(REMOTE, true);
    expect(told).toBe(2);
  });

  it("refuses a remote named by anything but a workspace id, and writes nothing", () => {
    const writes: string[] = [];
    const switches = new RelaySwitches({ file: "/x", read: () => "{}", write: (_f, text) => writes.push(text) });
    expect(() => switches.set("https://build-box:6722", true)).toThrow(/verified workspace id/);
    expect(writes).toEqual([]);
  });

  it("reads a file it cannot use as every switch off", () => {
    const dir = mkdtempSync(join(tmpdir(), "relay-switch-"));
    const file = join(dir, "coordinator-relay.json");
    writeFileSync(file, "not json");
    expect(new RelaySwitches({ file }).isOn(REMOTE)).toBe(false);
    writeFileSync(file, JSON.stringify({ version: 1, on: { [REMOTE]: { name: "x", since: "now" } } }));
    expect(new RelaySwitches({ file }).isOn(REMOTE)).toBe(false);
    writeFileSync(file, JSON.stringify({ version: 2, on: {} }));
    expect(new RelaySwitches({ file }).isOn(REMOTE)).toBe(false);
  });
});
