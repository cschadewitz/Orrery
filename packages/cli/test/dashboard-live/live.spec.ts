/**
 * The dashboard's live rows in a real browser engine (#2252, #2013). `pnpm run dashboard:live`,
 * after `pnpm run build`.
 *
 * The compiled CLI serves a hub with one workflow that parks at a gate, and a member reached
 * through a throwaway loopback sshd and enrolled with `orrery remote enroll --dashboard`, as in
 * `dashboard-two-daemons-2014.test.ts`. Chromium (the workspace's own Electron) signs in to the
 * hub with a `viewer` credential, and the page must show, without a reload:
 *
 * - an active run's status change within 2 seconds of `inputs.answer` returning;
 * - a stopped member as "Last heard" within 15 seconds of its process being stopped, left out of the totals with its last
 *   numbers kept, and as current again once it restarts.
 *
 * Both clocks start when the call that makes the change returns: they bound what a viewer waits
 * after that, and are not measured from the daemon's own transition times.
 *
 * Each window counts its own loads, so a page that only caught up by reloading fails.
 *
 * It is here and not beside the policy suite in `packages/dashboard/test/browser` because that
 * package may not import `@orrery/testing`, which starts the daemons and the sshd. It needs sshd
 * installed (Linux or macOS), and fails without it: it is run on purpose, so it skips nothing.
 */
import { test, expect, _electron as electron, type ElectronApplication, type Page } from "@playwright/test";
import { spawnSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  CLI_ENTRY,
  loopbackSshd,
  startTestDaemon,
  type LoopbackSshd,
  type TestDaemon,
} from "@orrery/testing/two-daemons";

const FLAG = "daemon-dashboard";
/** The bound #2009 set for a status change to show on an open page. */
const STATUS_CHANGE_MS = 2_000;
/** The bound #2013 set for a stopped member to show as "Last heard". */
const LAST_HEARD_MS = 15_000;
/** The hub's longest backoff and one read of the member: `HUB_BACKOFF_MAX_MS + HUB_READ_DEADLINE_MS`. */
const RETURN_MS = 80_000;
/** What one step of the set-up may take, so that a step that hangs says so before the whole set-up is over. */
const STEP_MS = 45_000;

const electronPath = createRequire(fileURLToPath(new URL("../../../app/package.json", import.meta.url)))(
  "electron",
) as unknown as string;
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];

/** Electron's main process: one hidden window on the URL it is given. */
const MAIN = `
const { app, BrowserWindow } = require("electron");
globalThis.openWindow = async () => {
  await app.whenReady();
  const window = new BrowserWindow({ show: false, webPreferences: { sandbox: true, contextIsolation: true } });
  void window.loadURL(process.argv[process.argv.length - 1]);
};
`;

/**
 * The window of `MAIN`'s program, opened once Playwright is connected. With `executablePath`, Playwright does not
 * hold the program back while it connects, and a window that it meets on its empty first document can leave
 * `electron.launch` waiting for good.
 */
async function openWindow(app: ElectronApplication): Promise<Page> {
  const opened = app.firstWindow();
  await app.evaluate(() => (globalThis as unknown as { openWindow: () => Promise<void> }).openWindow());
  return opened;
}

const GATED = `
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship, hold] }
  shipped: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped }
`;

let dir: string;
let sshd: LoopbackSshd | undefined;
let member: TestDaemon | undefined;
let hub: TestDaemon | undefined;
let app: ElectronApplication | undefined;
let page: Page;
let loads = 0;

/** Run the compiled CLI in `daemon`'s workspace and read its JSON. */
function cli<T>(daemon: TestDaemon, args: string[]): T {
  const out = spawnSync(process.execPath, [CLI_ENTRY, ...args, "--json"], {
    cwd: daemon.dir,
    encoding: "utf8",
    env: { ...process.env, ORRERY_EXPERIMENTAL: FLAG },
    timeout: STEP_MS,
  });
  const late = out.signal ? `orrery ${args.slice(0, 2).join(" ")} did not end within ${STEP_MS} ms. ` : "";
  expect(out.status, late + out.stderr).toBe(0);
  return JSON.parse(out.stdout) as T;
}

async function ask<T>(daemon: TestDaemon, method: string, params: unknown): Promise<T> {
  const answer = await daemon.call(method, params);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as T;
}

test.beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-live-"));
  // The fixture key runs what the client asked for, as a login shell would: the member's CLI.
  const shell = join(dir, "shell");
  await writeFile(
    shell,
    '#!/bin/sh\n[ -n "$SSH_ORIGINAL_COMMAND" ] || exit 0\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n',
    { mode: 0o755 },
  );
  const serverCommand = join(dir, "orrery");
  await writeFile(
    serverCommand,
    `#!/bin/sh\nORRERY_EXPERIMENTAL=${FLAG} exec '${process.execPath}' '${CLI_ENTRY}' "$@"\n`,
    { mode: 0o755 },
  );
  sshd = await loopbackSshd({ forcedCommand: shell });
  if (!sshd) throw new Error("dashboard:live needs sshd installed");
  member = await startTestDaemon({ name: "live-member", env: { ORRERY_EXPERIMENTAL: FLAG } });
  hub = await startTestDaemon({
    name: "live-hub",
    args: ["--dashboard"],
    env: { ORRERY_EXPERIMENTAL: FLAG },
    prepare: (store) => writeFile(join(store, "gated.yaml"), GATED),
    config: JSON.stringify({
      version: 1,
      workflows: ["gated.yaml"],
      templates: [],
      remotes: [
        {
          id: "member-box",
          name: "Member box",
          destination: `${userInfo().username}@127.0.0.1`,
          sshPort: sshd.port,
          identityFile: sshd.identity,
          remotePort: member.port,
          serverCommand,
          serverConfig: join(member.dir, "orrery.config.yaml"),
        },
      ],
      dashboard: { members: ["member-box"] },
    }),
  });
  cli(hub, ["remote", "enroll", "member-box", "--dashboard", "--host-key", sshd.hostKeyFingerprint]);
  const { token } = cli<{ token: string }>(hub, ["auth", "issue", "live-viewer", "--preset", "viewer"]);
  await writeFile(join(dir, "main.cjs"), MAIN);
  app = await electron.launch({
    timeout: STEP_MS,
    executablePath: electronPath,
    args: [...osSandboxArgs, `--user-data-dir=${join(dir, "profile")}`, join(dir, "main.cjs"), `${hub.url}/dashboard/`],
  });
  page = await openWindow(app);
  await page.getByLabel("Credential").fill(token);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Fleet");
  page.on("load", () => loads++);
});

test.afterAll(async () => {
  await app?.close();
  await hub?.close();
  await member?.close();
  await sshd?.close();
  if (dir) await rm(dir, { recursive: true, force: true });
});

test("an active run's status change shows within 2 seconds, without a reload (#2252)", async () => {
  const { runId } = await ask<{ runId: string }>(hub!, "runs.start", { workflowId: "gated" });
  await page.getByRole("navigation", { name: "Dashboard" }).getByRole("link", { name: "Runs" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Runs");
  const row = page.getByRole("listitem").filter({ has: page.locator(`a[href$="/runs/${runId}"]`) });
  await expect(row).toContainText("waiting");
  const before = loads;
  const { inputs } = await ask<{ inputs: { id: string }[] }>(hub!, "inputs.list", { runId });
  expect(inputs).toHaveLength(1);
  // The answer returns once the run has finished, so the change is recorded before the clock starts.
  const answered = await ask<{ run?: { status: string } }>(hub!, "inputs.answer", {
    requestId: inputs[0]!.id,
    runId,
    optionId: "ship",
  });
  expect(answered.run?.status).toBe("succeeded");
  await expect(row).toContainText("succeeded", { timeout: STATUS_CHANGE_MS });
  expect(loads).toBe(before);
});

test("a stopped member shows as Last heard within 15 seconds, then as current once it restarts (#2013)", async () => {
  await page.getByRole("navigation", { name: "Dashboard" }).getByRole("link", { name: "Fleet" }).click();
  const card = page.getByRole("region", { name: /^Member box/ });
  const totals = page.getByRole("region", { name: "Totals" });
  await expect(card).toContainText("Current", { timeout: RETURN_MS });
  await expect(totals).toContainText("Over 2 of 2 daemons");
  const before = loads;

  await member!.stop();
  await expect(card).toContainText("Last heard", { timeout: LAST_HEARD_MS });
  await expect(card).toContainText("Unreachable.");
  // What it last said is kept, marked as old, and counts towards no total.
  await expect(card).toContainText("Not current: this is what it said then.");
  await expect(card.getByRole("list", { name: "Key counts" })).toContainText("0 runs");
  await expect(totals).toContainText("Over 1 of 2 daemons");

  await member!.start();
  await expect(card).toContainText("Current", { timeout: RETURN_MS });
  await expect(card).not.toContainText("Last heard");
  await expect(totals).toContainText("Over 2 of 2 daemons");
  expect(loads).toBe(before);
});
