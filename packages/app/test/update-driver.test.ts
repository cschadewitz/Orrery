import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
const fake = vi.hoisted(() => ({
  options: vi.fn(),
  instance: {
    autoDownload: true,
    autoInstallOnAppQuit: true,
    allowPrerelease: true,
    allowDowngrade: true,
    logger: null,
    on: vi.fn(),
    off: vi.fn(),
    once: vi.fn(),
    checkForUpdates: vi.fn(() => Promise.resolve({ isUpdateAvailable: true, updateInfo: { version: "0.6.1" } })),
    downloadUpdate: vi.fn(() => Promise.resolve([])),
    quitAndInstall: vi.fn(),
  },
}));
vi.mock("electron-updater", () => ({
  default: {
    NsisUpdater: class {
      constructor(options: unknown) {
        fake.options(options);
        return fake.instance;
      }
    },
  },
}));
import {
  acceptsVersion,
  BEFORE_LAUNCH_MS,
  UPDATE_LAUNCH_ID_ENV,
  feedTokenFiles,
  installerEntry,
  readFeedToken,
  updateDriver,
  type UpdateDriverOptions,
} from "../src/main/update-driver.js";
afterEach(() => {
  vi.unstubAllEnvs();
  vi.clearAllMocks();
});
it("configures private HTTPS requests only in main and disables implicit install/prereleases", async () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-feed-"));
  try {
    const file = join(dir, "token");
    writeFileSync(file, "private-read-token\n");
    vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/stable/");
    vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", file);
    const driver = updateDriver(true, "win32", "arm64")!;
    expect(await driver.check()).toBe("0.6.1");
    expect(fake.options).toHaveBeenCalledWith({
      provider: "generic",
      url: "https://feed.example/stable/",
      channel: "latest-arm64",
      requestHeaders: { Authorization: "Bearer private-read-token" },
    });
    expect(fake.instance).toMatchObject({
      autoDownload: false,
      autoInstallOnAppQuit: false,
      allowPrerelease: false,
      allowDowngrade: false,
    });
    expect(fake.instance.downloadUpdate).not.toHaveBeenCalled();
    writeFileSync(file, "rotated");
    await driver.check();
    expect(fake.options).toHaveBeenLastCalledWith(
      expect.objectContaining({ requestHeaders: { Authorization: "Bearer rotated" } }),
    );
    fake.instance.checkForUpdates.mockRejectedValueOnce(new Error("401"));
    await expect(driver.check()).rejects.toThrow("401");
    expect(await driver.check()).toBe("0.6.1");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
it("refuses unsupported installs and non-HTTPS or credential-bearing URLs", async () => {
  expect(updateDriver(false, "win32", "x64")).toBeUndefined();
  expect(updateDriver(true, "linux", "x64")).toBeUndefined();
  for (const url of ["http://feed.example/", "https://user:secret@feed.example/", "https://feed.example/?secret=x"]) {
    vi.stubEnv("ORRERY_UPDATE_URL", url);
    await expect(updateDriver(true, "win32", "x64")!.check()).rejects.toThrow("Invalid update feed");
  }
  expect(fake.options).not.toHaveBeenCalled();
});

it("reports positive non-launch only before quitAndInstall is invoked", async () => {
  vi.stubEnv("ORRERY_UPDATE_URL", "http://invalid.example/");
  expect(await updateDriver(true, "win32", "x64")!.install()).toBe("not-launched");
  expect(fake.instance.quitAndInstall).not.toHaveBeenCalled();
});
it.each([false, true])("removes only its progress listener after download failure=%s", async (fails) => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-download-listener-fixture-"));
  try {
    writeFileSync(join(dir, "token"), "synthetic");
    vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/");
    vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", join(dir, "token"));
    const progress = vi.fn();
    let listener!: (value: { percent: number }) => void;
    fake.instance.on.mockImplementation((event, callback) => {
      if (event === "download-progress") listener = callback;
      return fake.instance;
    });
    fake.instance.downloadUpdate.mockImplementationOnce(async () => {
      listener({ percent: 37 });
      if (fails) throw new Error("synthetic failed download");
      return [];
    });
    const pending = updateDriver(true, "win32", "x64")!.download(progress);
    if (fails) await expect(pending).rejects.toThrow("synthetic failed download");
    else await pending;
    expect(progress).toHaveBeenCalledExactlyOnceWith(37);
    expect(fake.instance.off).toHaveBeenCalledExactlyOnceWith("download-progress", listener);
    expect(fake.instance.quitAndInstall).not.toHaveBeenCalled();
  } finally {
    fake.instance.on.mockReset();
    rmSync(dir, { recursive: true, force: true });
  }
});
it.each(["timeout", "error", "throw"] as const)(
  "treats post-invocation %s as unknown and removes the exact listener",
  async (kind) => {
    vi.useFakeTimers();
    const dir = mkdtempSync(join(tmpdir(), "orrery-installer-fixture-"));
    try {
      writeFileSync(join(dir, "token"), "synthetic");
      vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/");
      vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", join(dir, "token"));
      let failed!: () => void;
      fake.instance.once.mockImplementationOnce((_event, callback) => {
        failed = callback;
        return fake.instance;
      });
      if (kind === "throw")
        fake.instance.quitAndInstall.mockImplementationOnce(() => {
          throw new Error("raw secret");
        });
      const pending = updateDriver(true, "win32", "x64")!.install();
      const assertion = expect(pending).rejects.toThrow("Installer outcome is unknown");
      if (kind === "timeout") await vi.advanceTimersByTimeAsync(10000);
      if (kind === "error") failed();
      await assertion;
      failed(); // Duplicate/late callbacks cannot change the already classified outcome.
      // Silent, then relaunch: an interactive per-user installer would stop on "who should
      // this be installed for", where "all users" elevates into a second, per-machine install.
      expect(fake.instance.quitAndInstall).toHaveBeenCalledExactlyOnceWith(true, true);
      expect(fake.instance.off).toHaveBeenCalledExactlyOnceWith("error", failed);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      rmSync(dir, { recursive: true, force: true });
      vi.useRealTimers();
    }
  },
);

it("offers release candidates only to installs that opt in", async () => {
  expect(acceptsVersion("0.7.1", {})).toBe(true);
  expect(acceptsVersion("0.7.1-rc.1", {})).toBe(false);
  expect(acceptsVersion("0.7.1-rc.1", { ORRERY_UPDATE_PRERELEASE: "1" })).toBe(true);
  for (const value of ["true", "yes", "0", ""])
    expect(acceptsVersion("0.7.1-rc.1", { ORRERY_UPDATE_PRERELEASE: value })).toBe(false);
  const dir = mkdtempSync(join(tmpdir(), "orrery-feed-prerelease-"));
  try {
    writeFileSync(join(dir, "token"), "synthetic");
    vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/preview/");
    vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", join(dir, "token"));
    fake.instance.checkForUpdates.mockResolvedValue({ isUpdateAvailable: true, updateInfo: { version: "0.7.1-rc.1" } });
    const driver = updateDriver(true, "win32", "x64")!;
    expect(await driver.check()).toBeUndefined();
    vi.stubEnv("ORRERY_UPDATE_PRERELEASE", "1");
    expect(await driver.check()).toBe("0.7.1-rc.1");
    expect(fake.instance.allowDowngrade).toBe(false);
  } finally {
    fake.instance.checkForUpdates.mockReset();
    fake.instance.checkForUpdates.mockImplementation(() =>
      Promise.resolve({ isUpdateAvailable: true, updateInfo: { version: "0.6.1" } }),
    );
    rmSync(dir, { recursive: true, force: true });
  }
});

it("reads the feed credential from the env file, else the app folder, else the pre-rename folder", async () => {
  const local = mkdtempSync(join(tmpdir(), "orrery-feed-localappdata-"));
  try {
    const legacyDir = join(local, "ORCA"); // rename-keep: the folder before the rename
    const currentDir = join(local, "Orrery");
    mkdirSync(legacyDir, { recursive: true });
    mkdirSync(currentDir, { recursive: true });
    writeFileSync(join(legacyDir, "feed-token.txt"), "legacy-token\n");
    expect(feedTokenFiles({ LOCALAPPDATA: local }).at(-1)).toBe(join(legacyDir, "feed-token.txt"));
    expect(feedTokenFiles({ LOCALAPPDATA: local })[0]).toBe(join(currentDir, "feed-token.txt"));
    // Only the old folder has one: it is read.
    expect(readFeedToken(feedTokenFiles({ LOCALAPPDATA: local }))).toBe("legacy-token");
    // The app's own folder wins once it has one.
    writeFileSync(join(currentDir, "feed-token.txt"), "current-token\n");
    expect(readFeedToken(feedTokenFiles({ LOCALAPPDATA: local }))).toBe("current-token");
    // The environment's file, when named, is the only one read.
    const named = join(local, "named-token");
    expect(feedTokenFiles({ LOCALAPPDATA: local, ORRERY_UPDATE_TOKEN_FILE: named })).toEqual([named]);
    expect(readFeedToken([named])).toBe("");
    expect(feedTokenFiles({})).toEqual([]);

    vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/");
    vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", "");
    vi.stubEnv("LOCALAPPDATA", local);
    await updateDriver(true, "win32", "x64")!.check();
    expect(fake.options).toHaveBeenLastCalledWith(
      expect.objectContaining({ requestHeaders: { Authorization: "Bearer current-token" } }),
    );
    rmSync(join(currentDir, "feed-token.txt"), { force: true });
    rmSync(join(legacyDir, "feed-token.txt"), { force: true });
    await expect(updateDriver(true, "win32", "x64")!.check()).rejects.toThrow("Missing feed credential");
  } finally {
    rmSync(local, { recursive: true, force: true });
  }
});

it("names one installer, or none when the metadata is ambiguous (#995)", () => {
  const exe = { url: "Orrery-0.9.1-win-x64.exe", sha512: "a" };
  expect(installerEntry({ files: [exe, { url: "Orrery-0.9.1-win-x64.exe.blockmap", sha512: "b" }] })).toBe(exe);
  expect(installerEntry({ files: [exe, { url: "https://feed.example/other.EXE", sha512: "c" }] })).toBeUndefined();
  expect(installerEntry({ files: [] })).toBeUndefined();
  expect(installerEntry({})).toBeUndefined();
});
it.each(["recorded", "failed-download", "ambiguous", "recorder-throws", "not-offered"] as const)(
  "hands a verified download to the provenance recorder: %s (#995)",
  async (kind) => {
    const dir = mkdtempSync(join(tmpdir(), "orrery-provenance-driver-"));
    try {
      writeFileSync(join(dir, "token"), "synthetic");
      vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/ring/");
      vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", join(dir, "token"));
      const exe = { url: "Orrery-0.9.1-win-x64.exe", sha512: "digest" };
      const files = kind === "ambiguous" ? [exe, { url: "second.exe", sha512: "other" }] : [exe];
      fake.instance.checkForUpdates.mockResolvedValueOnce({
        isUpdateAvailable: kind !== "not-offered",
        // The channel file's flat installed-identity keys (#995 stage 3).
        updateInfo: { version: "0.9.1", files, orreryInstalledSha512: "identity", orreryInstalledFiles: 120 },
      } as never);
      fake.instance.downloadUpdate.mockImplementationOnce(async () => {
        if (kind === "failed-download") throw new Error("synthetic failed download");
        return [join(dir, "pending", "Orrery-0.9.1-win-x64.exe")] as never;
      });
      const onVerifiedDownload = vi.fn(async () => {
        if (kind === "recorder-throws") throw new Error("disk full");
      });
      const driver = updateDriver(true, "win32", "x64", { onVerifiedDownload })!;
      await driver.check();
      const pending = driver.download(() => undefined);
      if (kind === "failed-download") await expect(pending).rejects.toThrow("synthetic failed download");
      else await pending; // A recorder failure never fails the download.
      if (kind === "recorded" || kind === "recorder-throws")
        expect(onVerifiedDownload).toHaveBeenCalledExactlyOnceWith({
          appVersion: "0.9.1",
          arch: "x64",
          sha512: "digest",
          installedIdentity: { sha512: "identity", files: 120 },
          feedUrl: "https://feed.example/ring/",
          file: join(dir, "pending", "Orrery-0.9.1-win-x64.exe"),
        });
      else expect(onVerifiedDownload).not.toHaveBeenCalled();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

it.each(["recorded", "throws", "hangs", "no-download"] as const)(
  "writes the launch receipt right before the installer launches: %s (#995)",
  async (kind) => {
    vi.useFakeTimers();
    const dir = mkdtempSync(join(tmpdir(), "orrery-launch-driver-"));
    try {
      writeFileSync(join(dir, "token"), "synthetic");
      vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/");
      vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", join(dir, "token"));
      const file = join(dir, "pending", "Orrery-0.9.1-win-x64.exe");
      fake.instance.checkForUpdates.mockResolvedValueOnce({
        isUpdateAvailable: true,
        updateInfo: { version: "0.9.1", files: [{ url: "Orrery-0.9.1-win-x64.exe", sha512: "digest" }] },
      } as never);
      // Only a run that downloads consumes it; a leftover would leak into the next test.
      if (kind !== "no-download") fake.instance.downloadUpdate.mockResolvedValueOnce([file] as never);
      const order: string[] = [];
      fake.instance.quitAndInstall.mockImplementationOnce(() => order.push("launch"));
      const beforeLaunch = vi.fn(async (_launch: { launchId: string }) => {
        order.push("receipt");
        if (kind === "throws") throw new Error("disk full");
        if (kind === "hangs") await new Promise(() => undefined);
        return "recorded";
      });
      const driver = updateDriver(true, "win32", "x64", { beforeLaunch })!;
      await driver.check();
      if (kind !== "no-download") await driver.download(() => undefined);
      void driver.install(kind === "recorded" ? { goBackRecordId: "0b6f8a54-6d3e-4f0a-9c2b-7e1d5a3c9f10" } : undefined);
      await vi.advanceTimersByTimeAsync(kind === "hangs" ? BEFORE_LAUNCH_MS : 0);
      if (kind === "no-download") {
        expect(beforeLaunch).not.toHaveBeenCalled();
        expect(order).toEqual(["launch"]);
      } else {
        expect(beforeLaunch).toHaveBeenCalledExactlyOnceWith({
          appVersion: "0.9.1",
          arch: "x64",
          file,
          launchId: expect.stringMatching(/^[0-9a-f-]{36}$/),
          ...(kind === "recorded" ? { goBackRecordId: "0b6f8a54-6d3e-4f0a-9c2b-7e1d5a3c9f10" } : {}),
          signal: expect.any(AbortSignal),
        });
        // A failing or slow receipt never stops the install.
        expect(order).toEqual(["receipt", "launch"]);
      }
    } finally {
      vi.useRealTimers();
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

describe("launch receipt acceptance (#995)", () => {
  const setup = async (beforeLaunch: NonNullable<UpdateDriverOptions["beforeLaunch"]>) => {
    const dir = mkdtempSync(join(tmpdir(), "orrery-launch-accept-"));
    writeFileSync(join(dir, "token"), "synthetic");
    vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/");
    vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", join(dir, "token"));
    const file = join(dir, "pending", "Orrery-0.9.1-win-x64.exe");
    fake.instance.checkForUpdates.mockResolvedValueOnce({
      isUpdateAvailable: true,
      updateInfo: { version: "0.9.1", files: [{ url: "Orrery-0.9.1-win-x64.exe", sha512: "digest" }] },
    } as never);
    fake.instance.downloadUpdate.mockResolvedValueOnce([file] as never);
    // What the installer inherits: electron-updater spawns it with this process's environment.
    const inherited: (string | undefined)[] = [];
    fake.instance.quitAndInstall.mockImplementationOnce(() => inherited.push(process.env[UPDATE_LAUNCH_ID_ENV]));
    const driver = updateDriver(true, "win32", "x64", { beforeLaunch })!;
    await driver.check();
    await driver.download(() => undefined);
    return { dir, driver, inherited };
  };

  afterEach(() => {
    vi.useRealTimers();
    delete process.env[UPDATE_LAUNCH_ID_ENV];
  });

  it("hands the installer the launch id of a receipt committed before the deadline", async () => {
    vi.useFakeTimers();
    let id: string | undefined;
    const { dir, driver, inherited } = await setup(async (launch) => {
      id = launch.launchId;
      return "recorded";
    });
    try {
      void driver.install();
      await vi.advanceTimersByTimeAsync(0);
      expect(inherited).toEqual([id]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("keeps a receipt write held past its deadline inert: aborted, never handed to the installer, install goes on", async () => {
    vi.useFakeTimers();
    process.env[UPDATE_LAUNCH_ID_ENV] = "stale-from-an-earlier-launch";
    let release!: () => void;
    const held = new Promise<void>((resolve) => (release = resolve));
    const late: { id?: string; aborted?: boolean; result?: unknown } = {};
    const { dir, driver, inherited } = await setup(async (launch) => {
      late.id = launch.launchId;
      await held; // the receipt write stalls beyond BEFORE_LAUNCH_MS
      late.aborted = launch.signal.aborted;
      // A write that lands anyway, ignoring the abort, still names only its own launch id.
      writeFileSync(join(dir, `receipt.${launch.launchId}.json`), "{}");
      late.result = "recorded";
      return "recorded";
    });
    try {
      void driver.install();
      await vi.advanceTimersByTimeAsync(BEFORE_LAUNCH_MS);
      // The forward install went ahead without the receipt, and without any launch id.
      expect(inherited).toEqual([undefined]);
      release();
      await vi.advanceTimersByTimeAsync(0);
      expect(late).toMatchObject({ aborted: true, result: "recorded" });
      // The late "recorded" changes nothing: its id never reached an installer.
      expect(process.env[UPDATE_LAUNCH_ID_ENV]).toBeUndefined();
      expect(inherited).toEqual([undefined]);
      expect(late.id).toMatch(/^[0-9a-f-]{36}$/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it.each([
    ["refused", async () => "refused"],
    ["aborted", async () => "aborted"],
    ["throws", async () => Promise.reject(new Error("disk full"))],
  ])("accepts no launch id when the receipt is %s", async (_name, beforeLaunch) => {
    vi.useFakeTimers();
    const { dir, driver, inherited } = await setup(beforeLaunch);
    try {
      void driver.install();
      await vi.advanceTimersByTimeAsync(0);
      expect(inherited).toEqual([undefined]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("supervised install (#995)", () => {
  const prepare = async (options: Partial<UpdateDriverOptions>) => {
    const dir = mkdtempSync(join(tmpdir(), "orrery-supervised-"));
    writeFileSync(join(dir, "token"), "synthetic");
    vi.stubEnv("ORRERY_UPDATE_URL", "https://feed.example/");
    vi.stubEnv("ORRERY_UPDATE_TOKEN_FILE", join(dir, "token"));
    const file = join(dir, "pending", "Orrery-0.9.1-win-x64.exe");
    fake.instance.checkForUpdates.mockResolvedValueOnce({
      isUpdateAvailable: true,
      updateInfo: { version: "0.9.1", files: [{ url: "Orrery-0.9.1-win-x64.exe", sha512: "digest" }] },
    } as never);
    fake.instance.downloadUpdate.mockResolvedValueOnce([file] as never);
    fake.instance.quitAndInstall.mockReset();
    const driver = updateDriver(true, "win32", "x64", options)!;
    await driver.check();
    await driver.download(() => undefined);
    return { dir, driver, file };
  };

  afterEach(() => {
    vi.useRealTimers();
    delete process.env[UPDATE_LAUNCH_ID_ENV];
  });

  it.each([
    ["with relaunch", undefined, ["--updated", "/S", "--force-run"]],
    ["on quit, without relaunch", { relaunch: false }, ["--updated", "/S"]],
  ])(
    "quits only on the supervisor's acknowledgement that it launched the installer, %s",
    async (_name, installOptions, args) => {
      let id: string | undefined;
      const supervise = vi.fn(async (launch: { onSpawned: () => void }) => {
        launch.onSpawned();
        return "launched" as const;
      });
      const quit = vi.fn();
      const { dir, driver, file } = await prepare({
        beforeLaunch: async (launch) => {
          id = launch.launchId;
          return "recorded";
        },
        supervise,
        quit,
      });
      try {
        expect(await driver.install(installOptions)).toBe("launched");
        expect(supervise).toHaveBeenCalledExactlyOnceWith({
          launchId: id,
          appVersion: "0.9.1",
          arch: "x64",
          file,
          arguments: args,
          signal: expect.any(AbortSignal),
          onSpawned: expect.any(Function),
        });
        await new Promise((resolve) => setImmediate(resolve));
        expect(quit).toHaveBeenCalledOnce();
        // electron-updater never spawns the installer itself.
        expect(fake.instance.quitAndInstall).not.toHaveBeenCalled();
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    },
  );

  it.each([
    ["refuses before launching", async () => "refused" as const],
    ["throws before its spawn", async () => Promise.reject(new Error("no PowerShell"))],
  ])("installs the ordinary way, once, when the supervisor %s", async (_name, supervise) => {
    vi.useFakeTimers();
    const quit = vi.fn();
    const { dir, driver } = await prepare({ beforeLaunch: async () => "recorded", supervise, quit });
    try {
      void driver.install();
      await vi.advanceTimersByTimeAsync(0);
      expect(fake.instance.quitAndInstall).toHaveBeenCalledOnce();
      expect(quit).not.toHaveBeenCalled();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it.each([
    ["answers unknown", async (launch: { onSpawned: () => void }) => (launch.onSpawned(), "unknown" as const)],
    [
      "fails after its spawn",
      async (launch: { onSpawned: () => void }) => {
        launch.onSpawned();
        throw new Error("lost the answer");
      },
    ],
  ])(
    "reports the outcome as unknown and starts no second installer when the supervisor %s",
    async (_name, supervise) => {
      const quit = vi.fn();
      const { dir, driver } = await prepare({ beforeLaunch: async () => "recorded", supervise, quit });
      try {
        await expect(driver.install()).rejects.toThrow("Installer outcome is unknown");
        expect(fake.instance.quitAndInstall).not.toHaveBeenCalled();
        expect(quit).not.toHaveBeenCalled();
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    },
  );

  it("revokes a supervisor that has not started by the deadline: it never launches, and the one installer is the ordinary one", async () => {
    vi.useFakeTimers();
    const quit = vi.fn();
    const launches: string[] = [];
    let release!: () => void;
    const prepared = new Promise<void>((resolve) => (release = resolve));
    // Stands in for startSupervisor: slow preparation, then the synchronous abort check and spawn.
    const supervise = async (launch: { signal: AbortSignal; onSpawned: () => void }) => {
      await prepared;
      if (launch.signal.aborted) return "refused" as const;
      launches.push("supervisor");
      launch.onSpawned();
      return "launched" as const;
    };
    const { dir, driver } = await prepare({ beforeLaunch: async () => "recorded", supervise, quit });
    fake.instance.quitAndInstall.mockImplementation(() => launches.push("ordinary"));
    try {
      void driver.install();
      await vi.advanceTimersByTimeAsync(BEFORE_LAUNCH_MS);
      release(); // the supervisor's preparation finishes after the deadline
      await vi.advanceTimersByTimeAsync(0);
      expect(launches).toEqual(["ordinary"]);
      expect(quit).not.toHaveBeenCalled();
    } finally {
      fake.instance.quitAndInstall.mockReset();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("waits for the answer of a supervisor that started just before the deadline", async () => {
    vi.useFakeTimers();
    const quit = vi.fn();
    let answer!: (value: "launched") => void;
    const supervise = (launch: { onSpawned: () => void }) => {
      launch.onSpawned();
      return new Promise<"launched">((resolve) => (answer = resolve));
    };
    const { dir, driver } = await prepare({ beforeLaunch: async () => "recorded", supervise, quit });
    try {
      const result = driver.install();
      await vi.advanceTimersByTimeAsync(BEFORE_LAUNCH_MS * 2);
      expect(fake.instance.quitAndInstall).not.toHaveBeenCalled();
      answer("launched");
      expect(await result).toBe("launched");
      await vi.advanceTimersByTimeAsync(0);
      expect(quit).toHaveBeenCalledOnce();
      expect(fake.instance.quitAndInstall).not.toHaveBeenCalled();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("never supervises a launch whose receipt was not accepted", async () => {
    vi.useFakeTimers();
    const supervise = vi.fn(async () => "launched" as const);
    const { dir, driver } = await prepare({ beforeLaunch: async () => "refused", supervise, quit: vi.fn() });
    try {
      void driver.install();
      await vi.advanceTimersByTimeAsync(0);
      expect(supervise).not.toHaveBeenCalled();
      expect(fake.instance.quitAndInstall).toHaveBeenCalledOnce();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
