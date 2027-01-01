/**
 * The guest side of the Windows 11 restart check (#1768), run by `tools/windows-restart/run.mjs`
 * inside a Windows 11 VM, as the standard user `orrery`, over SSH. It runs in the INSTALLED app:
 * `Orrery.exe` with `ELECTRON_RUN_AS_NODE=1`, as the app runs its own daemon, so the first-run
 * boundary, the boot identity and the daemon are the installed build's own native addons and
 * bundled daemon. Only the app's first-run journal logic is this probe's copy, bundled from the
 * same commit by `packages/app/scripts/build-restart-probe.js`. Each command prints one JSON
 * result and exits non-zero on failure.
 *
 * - `interrupt <state.json>`: the session before the restart. Lays out an app workspace as setup
 *   does, reserves first-run ownership, and starts the installed daemon with the reservation's
 *   launch token, which attests itself as the workspace's writer (`writer.json`). Checks the
 *   same-boot routes (the attempt is not offered as a previous boot; ending it refuses while the
 *   daemon holds the lifetime fence), then exits without settling anything. The daemon is started
 *   detached, but over SSH it ends with the session that started it (the report records whether it
 *   was still running), so the restart finds an attempt whose writer already ended, unsettled.
 * - `after-restart <state.json>`: the first start after a real Windows restart. The boot identity
 *   the fence records must have changed (R1); the attempt must be offered as a previous-boot
 *   session (R2); ending it must still refuse for another attempt id and while anything holds the
 *   fence, writing nothing (R3); a person's confirmation then settles it, the journal verifies
 *   strictly, and nothing is offered any more (R4).
 * - `identities`: both Windows boot identities and the fence's, for the report.
 */
import { randomUUID } from "node:crypto";
import { spawn } from "node:child_process";
import { uptime } from "node:os";
import { existsSync, mkdirSync, openSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { basename, dirname, join } from "node:path";
import { stringify as stringifyYaml } from "yaml";
import {
  acquireFirstRunFence,
  fenceBoot,
  fenceDirectory,
  windowsBoot,
  windowsDirectory,
  windowsPrivateChild,
  windowsRead,
  windowsStart,
} from "@orrery/protocol/first-run-fence";
import {
  OWNERSHIP_DIRECTORY,
  REBOOT_SETTLEMENT,
  inspectFirstRunOwnership,
  reserveFirstRunOwnership,
} from "../../src/main/first-run/ownership.js";
import { endPreviousBootSession, previousBootAttempt } from "../../src/main/first-run/recovery.js";
import { FIRST_RUN_CONFIG, FIRST_RUN_STORE_DIR } from "../../src/main/first-run/setup.js";

interface State {
  workspace: string;
  reservationId: string;
  claimBoot: { bootId: string; hostHash: string; kernelDomain: string };
  daemonPid: number;
  before: Identities;
}
type Identities = ReturnType<typeof identities>;

const print = (value: unknown) => process.stdout.write(JSON.stringify(value) + "\n");
const fail = (value: Record<string, unknown>) => {
  print({ ok: false, ...value });
  process.exit(1);
};

// The installed app's own layout: Orrery.exe, and its resources beside it. Electron sets
// `process.resourcesPath` in the app; in Node mode it may not, and the first-run boundary loads
// its addons from there, so it is pinned to the installed tree here and checked below.
const installed = dirname(process.execPath);
const resources = join(installed, "resources");
const proc = process as NodeJS.Process & { resourcesPath?: string };
if (!proc.resourcesPath) proc.resourcesPath = resources;
const addons = join(resources, "native", "diagnostics", `win32-${process.arch}`);
if (process.platform !== "win32" || !process.env.ELECTRON_RUN_AS_NODE || basename(process.execPath) !== "Orrery.exe")
  fail({ error: `run me with the installed Orrery.exe and ELECTRON_RUN_AS_NODE=1, not ${process.execPath}` });
if (proc.resourcesPath !== resources || !existsSync(join(addons, "first_run_windows.node")))
  fail({ error: `the installed first-run boundary is not at ${addons}`, resourcesPath: proc.resourcesPath });

function identities() {
  const read = <T>(f: () => T): T | { error: string } => {
    try {
      return f();
    } catch (error) {
      return { error: error instanceof Error ? error.message : String(error) };
    }
  };
  return {
    fence: read(fenceBoot),
    start: read(windowsStart),
    bootEnvironment: read(() => windowsBoot().bootId),
    // When Windows last started, as it reports it (for the report only; never an identity).
    // When Windows last started, from its uptime (for the report only; never an identity).
    lastBoot: new Date(Date.now() - uptime() * 1000).toISOString(),
  };
}

const freePort = () =>
  new Promise<number>((resolve, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      server.close(() =>
        typeof address === "object" && address ? resolve(address.port) : reject(new Error("no port")),
      );
    });
  });

const attemptFiles = (workspace: string) => {
  const root = join(workspace, OWNERSHIP_DIRECTORY);
  return Object.fromEntries(readdirSync(root).map((name) => [name, readdirSync(join(root, name)).sort()]));
};

/** True when `f` throws (or rejects), and nothing in the journal changed. */
async function refusesUnchanged(workspace: string, f: () => Promise<unknown>) {
  const before = JSON.stringify(attemptFiles(workspace));
  try {
    await f();
    return false;
  } catch {
    return JSON.stringify(attemptFiles(workspace)) === before;
  }
}

async function interrupt(statePath: string) {
  const before = identities();
  const root = join(process.env.USERPROFILE ?? "", "orrery-restart");
  if (existsSync(root)) fail({ error: `${root} exists: the check needs a fresh profile` });
  mkdirSync(root);
  const project = join(root, "project");
  mkdirSync(project);
  // As setup makes an app workspace on Windows: the chosen folder is checked as a parent, and the
  // workspace is a new private child of it.
  const parent = windowsDirectory(root, "parent");
  const workspace = windowsPrivateChild(join(root, `orrery-workspace-${randomUUID()}`), parent).path;
  writeFileSync(
    join(workspace, FIRST_RUN_CONFIG),
    stringifyYaml({
      version: 1,
      storeDir: FIRST_RUN_STORE_DIR,
      agents: [],
      roles: {},
      plugins: [],
      hosts: [{ id: "local", type: "local" }],
      workspace: { provider: "local", root: project, hostId: "local" },
      workflows: [],
      humanInput: { mode: "pause" },
    }),
  );
  const owner = reserveFirstRunOwnership(workspace);
  if (!owner.launchToken) fail({ error: "the reservation offers no launch token" });
  const launchToken = owner.launchToken!();
  const port = await freePort();
  const entry = join(resources, "daemon", "orrery-daemon.mjs");
  // As daemon-process.ts starts the app's daemon, detached so it outlives this probe; its output
  // goes to a file, which outlives this probe too.
  const daemonLog = join(root, "daemon.log");
  const output = openSync(daemonLog, "a");
  const daemon = spawn(
    process.execPath,
    [entry, "--cwd", workspace, "serve", "--host", "127.0.0.1", "--port", String(port)],
    {
      cwd: workspace,
      env: { ...process.env, ELECTRON_RUN_AS_NODE: "1", ORRERY_FIRST_RUN_LAUNCH: launchToken },
      stdio: ["ignore", output, output],
      detached: true,
      windowsHide: true,
    },
  );
  const stderr = () => (existsSync(daemonLog) ? readFileSync(daemonLog, "utf8").slice(-4000) : "");
  const attempt = join(
    workspace,
    OWNERSHIP_DIRECTORY,
    readdirSync(join(workspace, OWNERSHIP_DIRECTORY)).sort().at(-1)!,
  );
  // Readable, not only there: while the daemon still writes the file, Windows refuses it to a reader.
  const attested = () => {
    try {
      return windowsRead(join(attempt, "writer.json"), 4096).length > 0;
    } catch {
      return false;
    }
  };
  let written = attested();
  for (let i = 0; i < 600 && !written && daemon.exitCode === null; i++) {
    await new Promise((resolve) => setTimeout(resolve, 100));
    written = attested();
  }
  if (!written)
    fail({
      error: "the installed daemon never attested itself as the writer",
      exitCode: daemon.exitCode,
      stderr: stderr(),
    });
  // The writer the daemon recorded is the one this reservation launched, on this boot.
  owner.check();
  const latest = inspectFirstRunOwnership(workspace, true).latest!;
  const claim = JSON.parse(latest.texts["claim.json"]!) as { boot: State["claimBoot"] };
  const sameBoot = {
    // A same-boot attempt is never offered as a previous boot's.
    notOffered: previousBootAttempt(workspace) === undefined,
    // Ending it refuses, and writes nothing, while its daemon holds the fence.
    endRefused: await refusesUnchanged(workspace, () =>
      endPreviousBootSession(workspace, latest.reservationId, () => {}),
    ),
  };
  const state: State = {
    workspace,
    reservationId: latest.reservationId,
    claimBoot: claim.boot,
    daemonPid: daemon.pid!,
    before,
  };
  writeFileSync(statePath, JSON.stringify(state, null, 2));
  daemon.unref();
  const ok = sameBoot.notOffered && sameBoot.endRefused && daemon.exitCode === null;
  print({
    ok,
    command: "interrupt",
    state,
    sameBoot,
    daemonRunning: daemon.exitCode === null,
    files: attemptFiles(workspace),
  });
  process.exit(ok ? 0 : 1);
}

async function afterRestart(statePath: string) {
  const state = JSON.parse(readFileSync(statePath, "utf8")) as State;
  const now = identities();
  const { workspace, reservationId } = state;
  const boot = fenceBoot();
  const checks: Record<string, boolean> = {};
  // R1: the fence sees a new boot of the same host.
  checks.R1_newBoot = boot.bootId !== state.claimBoot.bootId;
  checks.R1_sameHost = boot.hostHash === state.claimBoot.hostHash && boot.kernelDomain === state.claimBoot.kernelDomain;
  // R2: the interrupted session is offered as a previous boot's, and nothing else is.
  const offered = previousBootAttempt(workspace);
  checks.R2_offered = offered?.latest.reservationId === reservationId;
  // R3: confirmation still refuses another attempt id, and while anything holds the fence.
  checks.R3_otherIdRefused = await refusesUnchanged(workspace, () =>
    endPreviousBootSession(workspace, "00000000-0000-4000-8000-000000000000", () => {}),
  );
  const holder = await acquireFirstRunFence(fenceDirectory(workspace), () => undefined);
  try {
    checks.R3_heldFenceRefused = await refusesUnchanged(workspace, () =>
      endPreviousBootSession(workspace, reservationId, () => {}),
    );
  } finally {
    await new Promise<void>((resolve) => holder.close(() => resolve()));
  }
  // R4: a person's confirmation settles it, and the journal verifies strictly afterwards.
  let ended: unknown;
  try {
    ended = await endPreviousBootSession(workspace, reservationId, () => {});
  } catch (error) {
    ended = { error: error instanceof Error ? error.message : String(error) };
  }
  checks.R4_ended = JSON.stringify(ended) === JSON.stringify({ state: "ended", reservationId });
  const files = attemptFiles(workspace);
  checks.R4_settled =
    checks.R4_ended &&
    Object.values(files).some((names) => names.includes(REBOOT_SETTLEMENT)) &&
    (() => {
      try {
        return inspectFirstRunOwnership(workspace).latest?.settled === true;
      } catch {
        return false;
      }
    })();
  checks.R4_notOfferedAgain = checks.R4_ended && previousBootAttempt(workspace) === undefined;
  const ok = Object.values(checks).every(Boolean);
  print({ ok, command: "after-restart", checks, before: state.before, now, ended, files });
  process.exit(ok ? 0 : 1);
}

const [command, argument] = process.argv.slice(2);
try {
  if (command === "interrupt" && argument) await interrupt(argument);
  else if (command === "after-restart" && argument) await afterRestart(argument);
  else if (command === "identities") print({ ok: true, command, identities: identities() });
  else fail({ error: "usage: restart-probe.mjs interrupt|after-restart <state.json> | identities" });
} catch (error) {
  fail({
    command,
    error: error instanceof Error ? (error.stack ?? error.message) : String(error),
    identities: identities(),
  });
}
