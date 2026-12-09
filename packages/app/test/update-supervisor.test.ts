import { EventEmitter } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { InstallCompletionSchema } from "../src/main/update-provenance.js";
import {
  readPublisherNames,
  startSupervisor,
  superviseUpdate,
  supervisorEnvironment,
  SUPERVISOR_RESOURCE,
  SUPERVISOR_TIMEOUT_SECONDS,
  SupervisionOutcomeSchema,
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

/**
 * A spawn whose "supervisor" writes `outcome` (or nothing) into the launch directory after
 * `delayMs`, then exits; `event: "error"` stands for PowerShell failing to start at all.
 */
const fakeSpawn = (
  behaviour: { event?: "spawn" | "error"; outcome?: Record<string, unknown>; exit?: boolean } = {},
) => {
  const child = Object.assign(new EventEmitter(), { unref: vi.fn() });
  const spawn = vi.fn((_shell: string, args: string[]) => {
    setImmediate(() => {
      if (behaviour.event === "error") return child.emit("error", new Error("ENOENT"));
      child.emit("spawn");
      const requestFile = args[args.indexOf("-Request") + 1]!;
      if (behaviour.outcome)
        writeFileSync(
          join(dirname(requestFile), "outcome.json"),
          JSON.stringify({ version: 1, kind: "orrery-supervision-outcome", ...behaviour.outcome }),
        );
      if (behaviour.exit) setImmediate(() => child.emit("exit", 0));
    });
    return child;
  });
  return { spawn, child };
};
const LAUNCHED = { state: "launched", installerPid: 4242 };
const REFUSED = { state: "refused", code: 12, reason: "the installer is not the launched bytes" };
const deps = (spawn: unknown, extra: Record<string, unknown> = {}) => ({
  spawn: spawn as never,
  systemRoot: "C:\\Windows",
  pollMs: 5,
  ackMs: 200,
  ...extra,
});

it("writes the request and the script copy, starts Windows' own PowerShell in a hidden console, and returns its acknowledgement", async () => {
  const { spawn, child } = fakeSpawn({ outcome: LAUNCHED });
  const supervision = join(root, "supervision");
  const onSpawned = vi.fn();
  expect(await startSupervisor({ root: supervision, script, request, onSpawned }, deps(spawn))).toBe("launched");
  expect(onSpawned).toHaveBeenCalledOnce();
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
      "-Detach",
    ],
    {
      stdio: ["ignore", expect.any(Number), expect.any(Number)],
      windowsHide: true,
      env: expect.not.objectContaining({ PSModulePath: expect.anything() }),
    },
  );
  expect(child.unref).toHaveBeenCalled();
  // PowerShell's own output goes to a log beside the request; the exit is noted there too.
  const [, , options] = spawn.mock.calls[0]! as unknown as [string, string[], { stdio: [string, number, number] }];
  expect(options.stdio[1]).toBe(options.stdio[2]);
  child.emit("exit", 3, null);
  await vi.waitFor(() =>
    expect(readFileSync(join(dir, "supervisor.log"), "utf8")).toContain("[orrery] supervisor exited 3"),
  );
});

it("returns refused when the supervisor stops before starting the installer", async () => {
  const { spawn } = fakeSpawn({ outcome: REFUSED, exit: true });
  expect(await startSupervisor({ root: join(root, "s"), script, request }, deps(spawn))).toBe("refused");
});

it.each([
  ["exits without an answer", { exit: true }],
  ["never answers", {}],
  ["answers with something that does not parse", { outcome: { state: "launched" } }],
])("returns unknown when PowerShell started but %s", async (_name, behaviour) => {
  const { spawn } = fakeSpawn(behaviour);
  expect(await startSupervisor({ root: join(root, "s"), script, request }, deps(spawn))).toBe("unknown");
});

it.each([
  ["a partly written file", ['{"version":1,"kind":"orrery-super']],
  ["a file another process holds open", [new Error("EBUSY: resource busy or locked")]],
])("keeps waiting through %s and returns the answer published after it", async (_name, before) => {
  const { spawn } = fakeSpawn({});
  const answers: (string | Error)[] = [
    ...before,
    JSON.stringify({ version: 1, kind: "orrery-supervision-outcome", ...LAUNCHED }),
  ];
  const read = vi.fn(async () => {
    const next = answers.length > 1 ? answers.shift()! : answers[0]!;
    if (next instanceof Error) throw next;
    return next;
  });
  expect(await startSupervisor({ root: join(root, "s"), script, request }, deps(spawn, { read }))).toBe("launched");
  expect(read.mock.calls.length).toBeGreaterThanOrEqual(2);
});

it("settles unknown at the deadline even when a read of the answer stalls", async () => {
  const { spawn } = fakeSpawn({});
  const read = vi.fn(() => new Promise<string>(() => undefined));
  const started = Date.now();
  expect(await startSupervisor({ root: join(root, "s"), script, request }, deps(spawn, { read, ackMs: 50 }))).toBe(
    "unknown",
  );
  expect(Date.now() - started).toBeLessThan(2000);
});

it("returns refused when PowerShell never started", async () => {
  const { spawn } = fakeSpawn({ event: "error" });
  expect(await startSupervisor({ root: join(root, "s"), script, request }, deps(spawn))).toBe("refused");
});

it("starts nothing once the caller has aborted, even while its preparation is still running", async () => {
  const { spawn } = fakeSpawn({ outcome: LAUNCHED });
  const controller = new AbortController();
  const onSpawned = vi.fn();
  const pending = startSupervisor(
    { root: join(root, "s"), script, request, signal: controller.signal, onSpawned },
    deps(spawn),
  );
  controller.abort(); // the caller's deadline passes while the copy is being written
  expect(await pending).toBe("refused");
  expect(spawn).not.toHaveBeenCalled();
  expect(onSpawned).not.toHaveBeenCalled();
});

it("supervises a launch id once", async () => {
  const supervision = join(root, "supervision");
  mkdirSync(join(supervision, LAUNCH), { recursive: true });
  const { spawn } = fakeSpawn({ outcome: LAUNCHED });
  expect(await startSupervisor({ root: supervision, script, request }, deps(spawn))).toBe("refused");
  expect(spawn).not.toHaveBeenCalled();
});

it.each([
  ["no SystemRoot", { systemRoot: undefined }, {}],
  ["a relative SystemRoot", { systemRoot: "Windows" }, {}],
  ["a malformed launch id", {}, { launchId: "../x" }],
  ["a relative installer path", {}, { installer: "Orrery.exe" }],
  ["an installer path with a parent segment", {}, { installer: "C:\\a\\..\\b.exe" }],
  ["an argument with a quote", {}, { arguments: ['/D="C:\\x"'] }],
  ["a time limit over an hour", {}, { timeoutSeconds: 3601 }],
])("refuses %s, starting nothing", async (_name, extra, patch) => {
  const { spawn } = fakeSpawn({ outcome: LAUNCHED });
  expect(
    await startSupervisor({ root: join(root, "s"), script, request: { ...request, ...patch } }, deps(spawn, extra)),
  ).toBe("refused");
  expect(spawn).not.toHaveBeenCalled();
});

it("refuses when the bundled script cannot be read", async () => {
  const { spawn } = fakeSpawn({ outcome: LAUNCHED });
  expect(
    await startSupervisor({ root: join(root, "s"), script: join(root, "missing.ps1"), request }, deps(spawn)),
  ).toBe("refused");
  expect(spawn).not.toHaveBeenCalled();
});

it("finds PowerShell only under an absolute SystemRoot", () => {
  expect(systemPowerShell("C:\\Windows")).toBe("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
  expect(systemPowerShell("C:\\..\\x")).toBeUndefined();
  expect(systemPowerShell("\\\\server\\share")).toBeUndefined();
  expect(systemPowerShell(undefined)).toBeUndefined();
});

describe("the application handoff", () => {
  const receipt = (extra: Record<string, unknown> = {}) => ({
    version: 1,
    kind: "orrery-launch-receipt",
    launchId: LAUNCH,
    appVersion: "0.9.1",
    arch: "x64",
    sha512: request.sha512,
    size: 1234,
    from: "0.9.0",
    createdAt: "2026-12-09T01:00:00.000Z",
    ...extra,
  });
  const writeReceipt = (body: Record<string, unknown>, name = `0.9.1-x64.${LAUNCH}.json`) => {
    mkdirSync(join(root, "launch-receipts"), { recursive: true });
    writeFileSync(join(root, "launch-receipts", name), JSON.stringify(body));
  };
  const launch = () => ({
    launchId: LAUNCH,
    appVersion: "0.9.1",
    arch: "x64",
    file: request.installer,
    arguments: ["--updated", "/S", "--force-run"],
    signal: new AbortController().signal,
    onSpawned: vi.fn(),
  });
  const config = () => ({ root, script, updateConfig: join(root, "app-update.yml") });
  const yaml = (text: string) => () => Promise.resolve(text);

  it("asks the supervisor for this launch's receipt bytes, the packaged signers and the go-back paths", async () => {
    writeReceipt(receipt());
    const start = vi.fn(() => Promise.resolve("launched" as const));
    const handoff = launch();
    const supervise = superviseUpdate(config(), { start, readConfig: yaml("publisherName:\n  - Casey Example\n") });
    expect(await supervise(handoff)).toBe("launched");
    expect(start).toHaveBeenCalledOnce();
    expect(start).toHaveBeenCalledWith({
      root: join(root, "supervision"),
      script,
      request: {
        ...request,
        completions: join(root, "install-completions"),
      },
      signal: handoff.signal,
      onSpawned: handoff.onSpawned,
    });
  });

  it("starts nothing without a receipt for this exact launch id", async () => {
    const start = vi.fn(() => Promise.resolve("launched" as const));
    const supervise = superviseUpdate(config(), { start, readConfig: yaml("publisherName: Casey Example\n") });
    expect(await supervise(launch())).toBe("refused"); // none at all
    writeReceipt(receipt({ launchId: "11111111-2222-4333-8444-555555555555" }), `0.9.1-x64.${LAUNCH}.json`);
    expect(await supervise(launch())).toBe("refused"); // a receipt under this name for another launch
    writeReceipt(receipt(), `0.9.1-arm64.${LAUNCH}.json`);
    expect(await supervise({ ...launch(), arch: "arm64" })).toBe("refused"); // content names x64
    expect(start).not.toHaveBeenCalled();
  });

  it("starts nothing unless the updater config names the signers it accepts", async () => {
    writeReceipt(receipt());
    const start = vi.fn(() => Promise.resolve("launched" as const));
    const missing = () => Promise.reject(new Error("ENOENT"));
    expect(await superviseUpdate(config(), { start, readConfig: missing })(launch())).toBe("refused");
    for (const text of ["publisherName: []\n", "provider: generic\n", "publisherName:\n", "publisherName: null\n"])
      expect(await superviseUpdate(config(), { start, readConfig: yaml(text) })(launch()), text).toBe("refused");
    expect(start).not.toHaveBeenCalled();
  });

  it("passes the supervisor's answer through, refused included", async () => {
    writeReceipt(receipt());
    for (const answer of ["refused", "unknown"] as const) {
      const start = vi.fn(() => Promise.resolve(answer));
      const supervise = superviseUpdate(config(), { start, readConfig: yaml("publisherName: Casey Example\n") });
      expect(await supervise(launch())).toBe(answer);
      expect(start).toHaveBeenCalledOnce();
    }
  });
});

it("starts PowerShell without an inherited module path", () => {
  expect(
    supervisorEnvironment({ PATH: "C:\\Windows", PSModulePath: "C:\\pwsh7", psmodulepath: "x", HOME: undefined }),
  ).toEqual({
    PATH: "C:\\Windows",
  });
});

it("reads the updater's signers the way electron-updater does", async () => {
  const read = (text: string) => readPublisherNames("app-update.yml", () => Promise.resolve(text));
  expect(await read("publisherName: Casey Example\n")).toEqual(["Casey Example"]);
  expect(await read("publisherName:\n  - A\n  - B\n")).toEqual(["A", "B"]);
  expect(await read("provider: generic\n")).toEqual([]); // an unsigned build names none
  expect(await read("")).toBeUndefined();
  expect(await read("publisherName: []\n")).toBeUndefined();
  expect(await read("publisherName:\n  - 3\n")).toBeUndefined();
  expect(await read("publisherName: '  '\n")).toBeUndefined();
  expect(await read("- not a mapping\n")).toBeUndefined();
  expect(await readPublisherNames("missing", () => Promise.reject(new Error("ENOENT")))).toBeUndefined();
});

describe("the script and this module agree", () => {
  const ps1 = readFileSync(new URL("../build/win/orrery-update-supervisor.ps1", import.meta.url), "utf8");

  it("on the request's fields", () => {
    const block = /\$expected = @\(([\s\S]*?)\)/.exec(ps1)?.[1] ?? "";
    const fields = [...block.matchAll(/'([A-Za-z0-9]+)'/g)].map((match) => match[1]);
    expect(fields.sort()).toEqual(Object.keys(SupervisionRequestSchema.shape).sort());
  });

  it("on the acknowledgement it writes, before (refused) or right after (launched) the start", () => {
    expect(ps1).toContain("Write-Outcome @{ state = 'launched'; installerPid = $process.Id }");
    expect(ps1).toContain("Write-Outcome @{ state = 'refused'; code = $code; reason = $why }");
    // The launched acknowledgement comes only after the process started.
    expect(ps1.indexOf("state = 'launched'")).toBeGreaterThan(ps1.indexOf("[Diagnostics.Process]::Start($start)"));
    expect(
      SupervisionOutcomeSchema.safeParse({ version: 1, kind: "orrery-supervision-outcome", ...LAUNCHED }).success,
    ).toBe(true);
    expect(
      SupervisionOutcomeSchema.safeParse({ version: 1, kind: "orrery-supervision-outcome", ...REFUSED }).success,
    ).toBe(true);
    // A refusal after the start (time limit, non-zero exit) is no pre-launch refusal.
    expect(
      SupervisionOutcomeSchema.safeParse({ version: 1, kind: "orrery-supervision-outcome", ...REFUSED, code: 21 })
        .success,
    ).toBe(false);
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
