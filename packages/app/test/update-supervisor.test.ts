import { EventEmitter } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { InstallCompletionSchema } from "../src/main/update-provenance.js";
import {
  startSupervisor,
  SUPERVISOR_RESOURCE,
  SUPERVISOR_TIMEOUT_SECONDS,
  SupervisionRequestSchema,
  systemPowerShell,
} from "../src/main/update-supervisor.js";

const LAUNCH = "3f2c1b0a-9e8d-4c7b-8a69-5f4e3d2c1b0a";
const request = {
  launchId: LAUNCH,
  appVersion: "0.9.1",
  arch: "x64" as const,
  installer: "C:\\Users\\u\\AppData\\Local\\orrery-updater\\pending\\Orrery-0.9.1-win-x64.exe",
  sha512: `${"A".repeat(86)}==`,
  size: 1234,
  publisherNames: ["Casey Example"],
  arguments: ["--updated", "/S", "--force-run"],
  completions: "C:\\Users\\u\\AppData\\Roaming\\Orrery\\update-rollback\\install-completions",
  timeoutSeconds: SUPERVISOR_TIMEOUT_SECONDS,
};

let root: string;
let script: string;
beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "orrery-supervisor-"));
  script = join(root, "bundled.ps1");
  writeFileSync(script, "# the bundled supervisor\n");
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

/** A spawn that emits `event` on the next tick and records what it was asked to run. */
const fakeSpawn = (event: "spawn" | "error") => {
  const child = Object.assign(new EventEmitter(), { unref: vi.fn() });
  const spawn = vi.fn(() => {
    setImmediate(() => child.emit(event, event === "error" ? new Error("ENOENT") : undefined));
    return child;
  });
  return { spawn, child };
};

it("writes the request and the script copy, then starts Windows' own PowerShell detached", async () => {
  const { spawn, child } = fakeSpawn("spawn");
  const supervision = join(root, "supervision");
  const started = await startSupervisor(
    { root: supervision, script, request },
    { spawn: spawn as never, systemRoot: "C:\\Windows" },
  );
  expect(started).toBe(true);
  const dir = join(supervision, LAUNCH);
  expect(readFileSync(join(dir, "orrery-update-supervisor.ps1"), "utf8")).toBe("# the bundled supervisor\n");
  expect(SupervisionRequestSchema.parse(JSON.parse(readFileSync(join(dir, "request.json"), "utf8")))).toEqual({
    version: 1,
    kind: "orrery-update-supervision",
    ...request,
  });
  expect(spawn).toHaveBeenCalledExactlyOnceWith(
    "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
    [
      "-NoLogo",
      "-NoProfile",
      "-NonInteractive",
      "-ExecutionPolicy",
      "Bypass",
      "-File",
      join(dir, "orrery-update-supervisor.ps1"),
      "-Request",
      join(dir, "request.json"),
    ],
    { detached: true, stdio: "ignore", windowsHide: true },
  );
  expect(child.unref).toHaveBeenCalled();
});

it("supervises a launch id once", async () => {
  const supervision = join(root, "supervision");
  mkdirSync(join(supervision, LAUNCH), { recursive: true });
  const { spawn } = fakeSpawn("spawn");
  expect(
    await startSupervisor({ root: supervision, script, request }, { spawn: spawn as never, systemRoot: "C:\\Windows" }),
  ).toBe(false);
  expect(spawn).not.toHaveBeenCalled();
});

it("reports a supervisor that did not start", async () => {
  const { spawn, child } = fakeSpawn("error");
  expect(
    await startSupervisor(
      { root: join(root, "s"), script, request },
      { spawn: spawn as never, systemRoot: "C:\\Windows" },
    ),
  ).toBe(false);
  expect(child.unref).not.toHaveBeenCalled();
});

it.each([
  ["no SystemRoot", { systemRoot: undefined }, {}],
  ["a relative SystemRoot", { systemRoot: "Windows" }, {}],
  ["a malformed launch id", { systemRoot: "C:\\Windows" }, { launchId: "../x" }],
  ["a relative installer path", { systemRoot: "C:\\Windows" }, { installer: "Orrery.exe" }],
  ["an installer path with a parent segment", { systemRoot: "C:\\Windows" }, { installer: "C:\\a\\..\\b.exe" }],
  ["an argument with a quote", { systemRoot: "C:\\Windows" }, { arguments: ['/D="C:\\x"'] }],
  ["a time limit over an hour", { systemRoot: "C:\\Windows" }, { timeoutSeconds: 3601 }],
])("refuses %s, starting nothing", async (_name, deps, patch) => {
  const { spawn } = fakeSpawn("spawn");
  expect(
    await startSupervisor(
      { root: join(root, "s"), script, request: { ...request, ...patch } },
      { spawn: spawn as never, ...deps },
    ),
  ).toBe(false);
  expect(spawn).not.toHaveBeenCalled();
});

it("refuses when the bundled script cannot be read", async () => {
  const { spawn } = fakeSpawn("spawn");
  expect(
    await startSupervisor(
      { root: join(root, "s"), script: join(root, "missing.ps1"), request },
      { spawn: spawn as never, systemRoot: "C:\\Windows" },
    ),
  ).toBe(false);
  expect(spawn).not.toHaveBeenCalled();
});

it("finds PowerShell only under an absolute SystemRoot", () => {
  expect(systemPowerShell("C:\\Windows")).toBe("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
  expect(systemPowerShell("C:\\..\\x")).toBeUndefined();
  expect(systemPowerShell("\\\\server\\share")).toBeUndefined();
  expect(systemPowerShell(undefined)).toBeUndefined();
});

describe("the script and this module agree", () => {
  const ps1 = readFileSync(new URL("../build/win/orrery-update-supervisor.ps1", import.meta.url), "utf8");

  it("on the request's fields", () => {
    const block = /\$expected = @\(([\s\S]*?)\)/.exec(ps1)?.[1] ?? "";
    const fields = [...block.matchAll(/'([A-Za-z0-9]+)'/g)].map((match) => match[1]);
    expect(fields.sort()).toEqual(Object.keys(SupervisionRequestSchema.shape).sort());
  });

  it("on the completion record it writes, which promotion reads", () => {
    for (const key of ["launchId", "appVersion", "arch", "sha512", "size", "exitCode", "observer", "completedAt"])
      expect(ps1).toMatch(new RegExp(`^\\s+${key}\\s+=`, "m"));
    expect(ps1).toContain("observer    = 'update-supervisor-v1'");
    expect(
      InstallCompletionSchema.safeParse({
        version: 1,
        kind: "orrery-install-completion",
        launchId: LAUNCH,
        appVersion: "0.9.1",
        arch: "x64",
        sha512: request.sha512,
        size: 1234,
        exitCode: 0,
        observer: "update-supervisor-v1",
        completedAt: "2026-12-08T23:30:00.123Z",
      }).success,
    ).toBe(true);
  });

  it("on where the packaged script lands", () => {
    const builder = readFileSync(new URL("../electron-builder.yml", import.meta.url), "utf8");
    expect(builder).toContain(
      "- from: build/win/orrery-update-supervisor.ps1\n      to: update/orrery-update-supervisor.ps1",
    );
    expect(SUPERVISOR_RESOURCE.replaceAll("\\", "/")).toBe("update/orrery-update-supervisor.ps1");
  });
});
