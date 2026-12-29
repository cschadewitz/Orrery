/**
 * A real update, end to end, on Windows (#863, item 5; adopted from T3 Code's mock update
 * server). The installed version N asks this machine's copy of the feed Worker
 * (`tools/deploy/feed-local.js`, the Worker's own `handle` over a directory) for an update:
 *
 * - with a `preview` token, whose ring still holds N, it is told it is current;
 * - with an `internal` token, whose ring holds N+1, it is offered N+1, downloads it through
 *   the Worker and restarts into the installer, after which Windows reports N+1 installed.
 *
 * With automatic updates on (#566) the internal run presses nothing; the app checks and
 * downloads by itself, then one of two paths installs, one per job:
 *
 * - `ORRERY_UPDATE_MODE=automatic-idle`: the idle threshold is one second, so the idle install
 *   runs, and the updated app starts again by itself;
 * - `ORRERY_UPDATE_MODE=automatic-close`: idle never comes, and closing the window installs N+1
 *   without starting the app again.
 *
 * Otherwise (`manual`) automatic updates are turned off and every step is pressed.
 *
 * Two more jobs press every step with the incubating `update-go-back` flag on (#995), to show
 * the application handoff on a real installed app and the real NSIS update:
 *
 * - `ORRERY_UPDATE_MODE=handoff`: N and N+1 are signed with a throwaway certificate the job
 *   trusts, so N names a signer and hands the launch to the update supervisor, which runs the
 *   installer and records its completion;
 * - `ORRERY_UPDATE_MODE=handoff-refused`: unsigned, so N names no signer, refuses the handoff
 *   and installs the ordinary way, with no supervision and no completion record.
 *
 * Both check that exactly one installer process ran, that the app exits 0, and that the
 * updated app starts again (the restart passes `--force-run`).
 *
 * That covers the Worker's ring choice and authorization, the app's update driver and
 * electron-updater on an unsigned per-user install, with nothing published. It does not
 * prove the updated app relaunches, that Range requests were used (a full download passes
 * too), signed-feed acceptance or the prerelease opt-in. The feed workflow
 * (`feed-update-e2e.yml`) packages N and N+1, installs N, trusts a throwaway certificate for
 * `localhost` and starts the feed before this runs; the environment below says where.
 */
import { test, expect, chromium, type Browser, type Page } from "@playwright/test";
import { execFile, spawn, type ChildProcess } from "node:child_process";
import { mkdir, mkdtemp, readdir, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { promisify } from "node:util";

const execute = promisify(execFile);

function required(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set; feed-update-e2e.yml sets it`);
  return value;
}

const EXECUTABLE = required("ORRERY_UPDATE_EXECUTABLE");
const FEED_URL = required("ORRERY_UPDATE_URL");
const FROM = required("ORRERY_UPDATE_FROM");
const TO = required("ORRERY_UPDATE_TO");
const MODES = ["manual", "automatic-idle", "automatic-close", "handoff", "handoff-refused"] as const;
const MODE = MODES.find((mode) => mode === process.env.ORRERY_UPDATE_MODE) ?? "manual";
/** The workflow's lane. Its hosted ARM64 runner needs 7 to 8 minutes for an install, x64 less than one. */
const ARM64 = process.env.ARCH === "arm64";
const TOKEN_FILES = {
  internal: required("ORRERY_UPDATE_TOKEN_INTERNAL"),
  preview: required("ORRERY_UPDATE_TOKEN_PREVIEW"),
};

interface Snapshot {
  phase: string;
  current: string;
  version?: string;
}
interface UpdatesWindow {
  orrery: {
    connection: { read(): { state: string } };
    updates: { read(): Snapshot; act(action: string): Promise<{ ok: boolean; result?: Snapshot }> };
  };
}

/**
 * The installed app, started as a person would and driven over the renderer's DevTools
 * protocol. Not Playwright's Electron launcher: its Node inspector session holds the main
 * process open after the app quits, and the installer waits for that process to exit.
 */
interface Launched {
  /** The app's user data directory (`--user-data-dir`). */
  profile: string;
  child: ChildProcess;
  browser: Browser;
  page: Page;
  exited: Promise<void>;
}

const PORTS = { internal: 9341, preview: 9342 };

async function launch(ring: keyof typeof TOKEN_FILES): Promise<Launched> {
  const root = await mkdtemp(join(tmpdir(), `orrery-update-${ring}-`));
  const workspace = join(root, "workspace");
  await mkdir(workspace, { recursive: true });
  // The person's switch for automatic updates (#566), as the palette command writes it.
  await mkdir(join(root, "profile"), { recursive: true });
  await writeFile(
    join(root, "profile", "preferences.json"),
    `${JSON.stringify({ updates: { automatic: MODE.startsWith("automatic") } })}\n`,
  );
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value;
  Object.assign(env, {
    ORRERY_UPDATE_URL: FEED_URL,
    ORRERY_UPDATE_TOKEN_FILE: TOKEN_FILES[ring],
    // The bundled daemon gives the restart guards something real to stop.
    ORRERY_WORKSPACE: workspace,
  });
  delete env.ORRERY_UPDATE_PRERELEASE;
  // #995: the handoff jobs turn on automatic go-back's groundwork; every other job runs without it.
  if (MODE.startsWith("handoff")) env.ORRERY_INCUBATING = "update-go-back";
  else delete env.ORRERY_INCUBATING;
  // One install path per job: idle at once, or idle never (#566).
  if (MODE === "automatic-idle") env.ORRERY_UPDATE_IDLE_SECONDS = "1";
  else if (MODE === "automatic-close") env.ORRERY_UPDATE_IDLE_SECONDS = "1000000000";
  else delete env.ORRERY_UPDATE_IDLE_SECONDS;
  delete env.ELECTRON_RUN_AS_NODE;
  const port = PORTS[ring];
  const child = spawn(EXECUTABLE, [`--user-data-dir=${join(root, "profile")}`, `--remote-debugging-port=${port}`], {
    env,
    stdio: ["ignore", "pipe", "pipe"],
  });
  const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
  // The main process's own output, in the workflow log beside the feed's request log.
  child.stdout?.on("data", (chunk: Buffer) => process.stdout.write(`[${ring}] ${chunk.toString()}`));
  child.stderr?.on("data", (chunk: Buffer) => process.stdout.write(`[${ring}] ${chunk.toString()}`));
  let browser: Browser | undefined;
  await expect
    .poll(
      async () => {
        expect(child.exitCode, "the app exited during startup").toBeNull();
        browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`).catch(() => undefined);
        return browser !== undefined;
      },
      { timeout: 60_000, message: "the app's DevTools endpoint answers" },
    )
    .toBe(true);
  const context = browser!.contexts()[0]!;
  const page = context.pages()[0] ?? (await context.waitForEvent("page", { timeout: 60_000 }));
  await page.waitForFunction(
    () => (window as unknown as UpdatesWindow).orrery?.connection.read().state === "live",
    undefined,
    { timeout: 60_000 },
  );
  return { profile: join(root, "profile"), child, browser: browser!, page, exited };
}

/** Close the window (the app quits with its last window), or end the process if it will not. */
async function stop({ child, browser, page, exited }: Launched): Promise<void> {
  if (child.exitCode === null) await page.close().catch(() => undefined);
  await browser.close().catch(() => undefined);
  const settled = await Promise.race([
    exited.then(() => true),
    new Promise<false>((r) => setTimeout(r, 20_000, false)),
  ]);
  if (!settled) {
    child.kill();
    await exited;
  }
}

/**
 * Whether a restart's answer means the app will not quit. A launched install may answer
 * `restarting` ("waiting for this app to exit") just before the app exits: that one is not a
 * refusal, so the wait goes on until the app is gone.
 */
function refused(answer: unknown): boolean {
  if (answer === undefined) return false;
  const reply = answer as { ok?: boolean; result?: { phase?: string } };
  return !(reply.ok === true && reply.result?.phase === "restarting");
}

async function act(page: Page, action: string): Promise<Snapshot> {
  const reply = await page.evaluate((a) => (window as unknown as UpdatesWindow).orrery.updates.act(a), action);
  expect(reply.ok, `updates.act(${action})`).toBe(true);
  return reply.result!;
}

/**
 * DisplayVersion of the per-user Orrery install, as Apps & features shows it. Read with reg.exe,
 * not PowerShell: the installer starts PowerShell for its own checks, and on the arm64 runner
 * a PowerShell started every poll slowed those checks enough to outlast the wait.
 */
async function installedVersion(): Promise<string> {
  const { stdout } = await execute("reg", [
    "query",
    "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    "/s",
  ]);
  for (const block of stdout.split(/\r?\n(?=HKEY_)/)) {
    const value = (name: string) => new RegExp(`^\\s+${name}\\s+REG_SZ\\s+(.*)$`, "m").exec(block)?.[1]?.trim();
    if (value("DisplayName")?.startsWith("Orrery")) return value("DisplayVersion") ?? "";
  }
  return "";
}

/**
 * Installer, uninstaller, elevation and app processes and everything they started (what an
 * installer that does not finish is waiting on), as "PID<PARENT NAME COMMAND", for the log.
 */
async function installerProcesses(): Promise<string> {
  const { stdout } = await execute("powershell", [
    "-NoProfile",
    "-Command",
    "$all = Get-CimInstance Win32_Process; $ids = @{}; " +
      "$all | Where-Object { $_.Name -match 'Orrery|Un_|elevate|nsis' } | ForEach-Object { $ids[$_.ProcessId] = 1 }; " +
      "do { $n = $ids.Count; $all | Where-Object { $ids.ContainsKey($_.ParentProcessId) } | " +
      "ForEach-Object { $ids[$_.ProcessId] = 1 } } while ($ids.Count -ne $n); " +
      "$all | Where-Object { $ids.ContainsKey($_.ProcessId) } | " +
      "ForEach-Object { '{0}<{1} {2} {3}' -f $_.ProcessId, $_.ParentProcessId, $_.Name, $_.CommandLine }",
  ]).catch(() => ({ stdout: "(process list failed)" }));
  return stdout.trim().split(/\r?\n/).join(" | ");
}

test.describe.configure({ mode: "serial" });

test("the installed version is the one being updated from", async () => {
  expect(await installedVersion()).toBe(FROM);
});

test("a preview token, whose ring holds the installed version, is not offered the update", async () => {
  const launched = await launch("preview");
  try {
    const state = await act(launched.page, "check");
    expect(state).toMatchObject({ phase: "current", current: FROM });
    expect(state.version).toBeUndefined();
  } finally {
    await stop(launched);
  }
});

// The automatic runs (#566) cover the internal ring with nothing pressed; one install per job.
if (MODE === "manual")
  test("an internal token is offered the next version, downloads it and installs it", async () => {
    // Each step has its own bound, so a hang names the step; the feed's request log is in the
    // workflow output.
    test.setTimeout(ARM64 ? 1_800_000 : 1_200_000);
    const launched = await launch("internal");
    const { child, page } = launched;
    let quit = false;
    void launched.exited.then(() => (quit = true));
    try {
      await test.step(
        "check",
        async () => {
          expect(await act(page, "check")).toMatchObject({ phase: "available", current: FROM, version: TO });
        },
        { timeout: 120_000 },
      );
      await test.step(
        "download",
        async () => {
          expect(await act(page, "download")).toMatchObject({ phase: "ready" });
        },
        { timeout: 360_000 },
      );
      await test.step("restart into the installer", async () => {
        // Restart hands over to the installer and quits, so a successful call never answers. An
        // answer is a refusal or an unknown installer outcome: fail with it rather than wait.
        let answer: unknown;
        void page
          .evaluate(() => (window as unknown as UpdatesWindow).orrery.updates.act("restart"))
          .then((reply) => (answer = reply))
          .catch(() => undefined);
        await expect.poll(() => quit || refused(answer), { timeout: 120_000 }).toBe(true);
        expect(quit, `the app quits into the installer; restart answered ${JSON.stringify(answer)}`).toBe(true);
        expect(child.exitCode, "the app's exit code").toBe(0);
      });
    } finally {
      await stop(launched);
    }
    await test.step("installed version", async () => {
      // What the update left running while Windows still reports the old version, in the log:
      // an installer that never started reads differently from one that waits or fails.
      const watch = setInterval(() => {
        void installerProcesses().then((lines) => process.stdout.write(`[installer] ${lines || "none"}\n`));
      }, 60_000);
      try {
        await expect
          .poll(installedVersion, {
            timeout: ARM64 ? 900_000 : 480_000,
            intervals: [5_000],
            message: `Windows reports ${TO} installed`,
          })
          .toBe(TO);
      } finally {
        clearInterval(watch);
      }
    });
  });

/** Running copies of the installed app (not its installer or uninstaller), by image name. */
async function appProcesses(): Promise<number> {
  const { stdout } = await execute("tasklist", ["/FI", `IMAGENAME eq ${basename(EXECUTABLE)}`, "/FO", "CSV", "/NH"]);
  return stdout.split(/\r?\n/).filter((line) => line.startsWith(`"${basename(EXECUTABLE)}"`)).length;
}

/** Waits until the app, pressing nothing, reports the downloaded update (or has already left). */
async function downloadedByItself(page: Page, quit: () => boolean): Promise<void> {
  const escaped = TO.replaceAll(".", "\\.");
  await expect
    .poll(
      async () => {
        if (quit()) return "quit";
        return page
          .evaluate(() => (window as unknown as UpdatesWindow).orrery.updates.read())
          .then((state) => `${state.phase} ${state.version ?? ""}`.trim())
          .catch(() => (quit() ? "quit" : "unreadable"));
      },
      { timeout: 600_000, intervals: [5_000], message: "the app checks and downloads by itself" },
    )
    .toMatch(new RegExp(`^(ready ${escaped}|restarting ${escaped}|quit)$`));
}

if (MODE === "automatic-idle")
  test("automatic, idle: nothing pressed, it installs N+1 and starts the updated app (#566)", async () => {
    test.setTimeout(1_500_000);
    const launched = await launch("internal");
    const { child, page } = launched;
    let quit = false;
    void launched.exited.then(() => (quit = true));
    try {
      await test.step("checks and downloads on its own", () => downloadedByItself(page, () => quit), {
        timeout: 620_000,
      });
      await test.step("installs once idle, with nothing pressed", async () => {
        // The scheduler ticks every minute and retries every five; nothing here acts.
        await expect.poll(() => quit, { timeout: 480_000, intervals: [5_000] }).toBe(true);
        expect(child.exitCode, "the app's exit code").toBe(0);
      });
    } finally {
      await stop(launched);
    }
    await test.step("installed version", async () => {
      await expect
        .poll(installedVersion, { timeout: 480_000, intervals: [5_000], message: `Windows reports ${TO} installed` })
        .toBe(TO);
    });
    await test.step("the updated app starts again by itself", async () => {
      // The old process is gone (above), so a running copy is the one the installer started.
      await expect
        .poll(appProcesses, { timeout: 180_000, intervals: [5_000], message: "the updated app is running" })
        .toBeGreaterThan(0);
    });
  });

if (MODE === "automatic-close")
  test("automatic, close: closing the window installs N+1 and does not start the app again (#566)", async () => {
    test.setTimeout(1_500_000);
    const launched = await launch("internal");
    const { child, page } = launched;
    let quit = false;
    void launched.exited.then(() => (quit = true));
    try {
      await test.step("checks and downloads on its own", () => downloadedByItself(page, () => quit), {
        timeout: 620_000,
      });
      expect(quit, "nothing installs before the window closes (idle never comes in this job)").toBe(false);
      await test.step("closing the window installs instead of just closing", async () => {
        // What the hidden window reports while the close install runs, for the log.
        const watch = setInterval(() => {
          void page
            .evaluate(() => (window as unknown as UpdatesWindow).orrery.updates.read())
            .then((state) => process.stdout.write(`[close] ${JSON.stringify(state)}\n`))
            .catch(() => undefined);
        }, 1_000);
        // The window's own close button: WM_CLOSE to the app's main window, as a click sends it.
        try {
          await execute("powershell", [
            "-NoProfile",
            "-Command",
            `if (-not (Get-Process -Id ${child.pid}).CloseMainWindow()) { exit 1 }`,
          ]);
          await expect.poll(() => quit, { timeout: 180_000 }).toBe(true);
        } finally {
          clearInterval(watch);
        }
        expect(child.exitCode, "the app's exit code").toBe(0);
      });
    } finally {
      await stop(launched);
    }
    await test.step("installed version", async () => {
      await expect
        .poll(installedVersion, { timeout: 480_000, intervals: [5_000], message: `Windows reports ${TO} installed` })
        .toBe(TO);
    });
    await test.step("the app does not start again", async () => {
      // Long enough for a relaunch the installer would have made at its end.
      for (let i = 0; i < 6; i++) {
        expect(await appProcesses(), "no running copy of the app after a close install").toBe(0);
        await new Promise((resolve) => setTimeout(resolve, 5_000));
      }
    });
  });

/** Running installer processes for N+1 (the updater's cached `Orrery-<N+1>-win-<arch>.exe`), by PID. */
async function installerPids(): Promise<number[]> {
  const { stdout } = await execute("tasklist", ["/FO", "CSV", "/NH"]);
  const prefix = `"Orrery-${TO}-win-`.toLowerCase();
  return stdout
    .split(/\r?\n/)
    .filter((line) => line.toLowerCase().startsWith(prefix))
    .map((line) => Number(line.split('","')[1]))
    .filter((pid) => Number.isInteger(pid) && pid > 0);
}

/** Every file under `dir` with its text (they are small JSON records and the script copy's name), for the log. */
async function describe(dir: string): Promise<string> {
  const entries = await readdir(dir, { recursive: true, withFileTypes: true }).catch(() => []);
  const lines = await Promise.all(
    entries
      .filter((entry) => entry.isFile())
      .map(async (entry) => {
        const path = join(entry.parentPath, entry.name);
        const text = entry.name.endsWith(".ps1") ? "(script copy)" : await readFile(path, "utf8").catch(String);
        return `${path}: ${text.trim()}`;
      }),
  );
  return lines.join("\n[rollback] ") || "(empty)";
}

/** The JSON files directly in `dir`, parsed, or none when it does not exist. */
async function records(dir: string): Promise<Array<Record<string, unknown>>> {
  const names = await readdir(dir).catch(() => [] as string[]);
  return Promise.all(
    names
      .filter((name) => name.endsWith(".json"))
      .map(async (name) => JSON.parse(await readFile(join(dir, name), "utf8")) as Record<string, unknown>),
  );
}

if (MODE === "handoff" || MODE === "handoff-refused")
  test(`go-back on, ${MODE}: the restart installs N+1 with one installer and starts the updated app (#995)`, async () => {
    test.setTimeout(1_500_000);
    const launched = await launch("internal");
    const { child, page, profile } = launched;
    const rollback = join(profile, "update-rollback");
    let quit = false;
    void launched.exited.then(() => (quit = true));
    // Every installer process seen from the restart until Windows reports N+1.
    const seen = new Set<number>();
    let sampling = false;
    let sampler: ReturnType<typeof setInterval> | undefined;
    try {
      await test.step("the packaged app names the signers its handoff needs", async () => {
        const config = await readFile(join(dirname(EXECUTABLE), "resources", "app-update.yml"), "utf8");
        if (MODE === "handoff") expect(config).toMatch(/^publisherName:/m);
        else expect(config).not.toMatch(/^publisherName:/m);
      });
      await test.step(
        "check",
        async () => {
          expect(await act(page, "check")).toMatchObject({ phase: "available", current: FROM, version: TO });
        },
        { timeout: 120_000 },
      );
      await test.step(
        "download",
        async () => {
          expect(await act(page, "download")).toMatchObject({ phase: "ready" });
        },
        { timeout: 360_000 },
      );
      await test.step("restart hands over and the app exits", async () => {
        sampler = setInterval(() => {
          if (sampling) return;
          sampling = true;
          void installerPids()
            .then((pids) => pids.forEach((pid) => seen.add(pid)))
            .catch(() => undefined)
            .finally(() => (sampling = false));
        }, 250);
        let answer: unknown;
        void page
          .evaluate(() => (window as unknown as UpdatesWindow).orrery.updates.act("restart"))
          .then((reply) => (answer = reply))
          .catch(() => undefined);
        // The supervisor hashes and checks the signature before it answers: allow its two minutes.
        await expect.poll(() => quit || refused(answer), { timeout: 180_000 }).toBe(true);
        if (!quit) process.stdout.write(`[rollback] ${await describe(rollback)}\n`);
        expect(quit, `the app quits for the installer; restart answered ${JSON.stringify(answer)}`).toBe(true);
        expect(child.exitCode, "the app's exit code").toBe(0);
      });
    } finally {
      await stop(launched);
    }
    try {
      await test.step("installed version", async () => {
        await expect
          .poll(installedVersion, { timeout: 480_000, intervals: [2_000], message: `Windows reports ${TO} installed` })
          .toBe(TO);
      });
      await test.step("the updated app starts again by itself", async () => {
        await expect
          .poll(appProcesses, { timeout: 180_000, intervals: [2_000], message: "the updated app is running" })
          .toBeGreaterThan(0);
      });
    } finally {
      clearInterval(sampler);
    }
    await test.step("exactly one installer ran", () => {
      expect([...seen], "installer processes seen").toHaveLength(1);
    });
    // What the go-back left on disk, supervisor logs included, for the workflow log.
    process.stdout.write(`[rollback] ${await describe(rollback)}\n`);
    const receipts = await records(join(rollback, "launch-receipts"));
    expect(receipts, "one accepted launch").toHaveLength(1);
    const launchId = receipts[0]!.launchId as string;
    if (MODE === "handoff")
      await test.step("the supervisor ran it and recorded its completion", async () => {
        const outcome = JSON.parse(await readFile(join(rollback, "supervision", launchId, "outcome.json"), "utf8"));
        expect(outcome).toMatchObject({ state: "launched", installerPid: [...seen][0] });
        await expect
          .poll(() => records(join(rollback, "install-completions")), { timeout: 60_000 })
          .toEqual([
            expect.objectContaining({
              launchId,
              appVersion: TO,
              sha512: receipts[0]!.sha512,
              size: receipts[0]!.size,
              exitCode: 0,
              observer: "update-supervisor-v1",
            }),
          ]);
      });
    else
      await test.step("nothing was supervised and nothing records a completion", async () => {
        expect(await readdir(join(rollback, "supervision")).catch(() => [])).toEqual([]);
        expect(await records(join(rollback, "install-completions"))).toEqual([]);
      });
  });
