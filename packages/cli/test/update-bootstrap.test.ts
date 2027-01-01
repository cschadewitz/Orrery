/** Real CLI consumers and authenticated closed read-only startup with disposable auth. */
import { execFile, spawn, type ChildProcess } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, writeFile, readdir, lstat } from "node:fs/promises";
import { createServer, type Server } from "node:net";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { afterEach, expect, it, vi } from "vitest";
import { fsyncSync } from "node:fs";
import { ClosedUpdateWindow, enterUpdateWriter, provisionUpdateWindow } from "@orrery/protocol/update-window";
import { bootstrapLocalOwner, openAuthDirectory } from "@orrery/daemon";
import { DaemonClient } from "../../app/src/client/daemon-client.js";
import { LocalDaemonToken } from "../../app/src/client/auth.js";
import { FirstRunRecovery, bindQuiescentConfiguration } from "../../app/src/main/first-run/recovery.js";
import { randomUUID } from "node:crypto";
import {
  fenceBoot,
  fenceDirectory,
  fenceHash,
  fenceWrite,
  acquireFirstRunFence,
} from "@orrery/protocol/first-run-fence";
import {
  fencePorts,
  selectFenceDirectory,
  selectOverlappingDirectory,
} from "../../protocol/test/fixtures/fence-ports.js";

// Only the bulk provisioning test turns flushes off: its 128 fixtures make about 1,150 synchronous
// fsyncs, so on a runner with slow disk flushes its wall time tracked disk latency (#1224).
let skipFsync = false;
vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  return { ...fs, fsyncSync: vi.fn((fd: number) => (skipFsync ? undefined : fs.fsyncSync(fd))) };
});

const roots: string[] = [],
  children: ChildProcess[] = [],
  owners: ClosedUpdateWindow[] = [],
  listeners: Server[] = [];
afterEach(async () => {
  for (const child of children.splice(0))
    if (child.exitCode === null && child.signalCode === null) {
      const done = new Promise<void>((resolve) => child.once("close", () => resolve()));
      child.kill("SIGTERM");
      await done;
    }
  for (const owner of owners.splice(0)) await owner.detach();
  for (const server of listeners.splice(0))
    if (server.listening) await new Promise<void>((done) => server.close(() => done()));
  for (const root of roots.splice(0)) await rm(root, { recursive: true, force: true });
});
type FixtureLayout = { base: string; workspace: string; control: string };
async function fixture(beforeProvision?: (layout: FixtureLayout) => Promise<void>, overlap?: "first" | "later") {
  for (let attempt = 0; ; attempt++) {
    const base = await mkdtemp(join(process.cwd(), "orrery-update-"));
    roots.push(base);
    let workspace = join(base, "workspace");
    const control = join(base, "recovery");
    await mkdir(workspace, { mode: 0o700 });
    await mkdir(control, { mode: 0o700 });
    // Fenced roots get identities whose slots lie outside kernel autobind (#807, #819, #1084),
    // so only the contention a test injects can refuse them. The workspace also holds the
    // first-run fence's port (#1088).
    if (overlap) workspace = await selectOverlappingDirectory(workspace, overlap);
    else await selectFenceDirectory(workspace, [], { updateWindow: true, firstRun: true });
    await selectFenceDirectory(control);
    await mkdir(join(workspace, ".orrery"), { mode: 0o700 });
    await writeFile(join(workspace, "orrery.config.yaml"), "storeDir: .orrery\n", { mode: 0o600 });
    const layout = { base, workspace, control };
    await beforeProvision?.(layout);
    try {
      await provisionUpdateWindow(layout.control, [layout.workspace]);
    } catch (error) {
      // Production has awaited partial listener cleanup. Select another disposable
      // identity only during initial provisioning, never after capture or child startup.
      await rm(base, { recursive: true, force: true });
      if ((error as NodeJS.ErrnoException).code !== "EADDRINUSE" || attempt >= 4) throw error;
      continue;
    }
    const owner = new ClosedUpdateWindow(layout.control);
    owners.push(owner);
    return { ...layout, owner };
  }
}
/**
 * A fixture whose update window is closed and captured, for tests that start from a captured
 * window. Selection probes the slots free, but a fixture in another worker can bind one before
 * this capture does (the window `claimFencePorts` leaves open), and capture then refuses with
 * EADDRINUSE, leaving the window draining. Then this discards the fixture and takes a fresh one,
 * as initial provisioning does: nothing has started yet. `prepare` runs on each fixture before
 * closure, as the tests did before capturing.
 */
async function capturedFixture<T = void>(
  prepare?: (f: Awaited<ReturnType<typeof fixture>>) => Promise<T>,
  overlap?: "first" | "later",
) {
  for (let attempt = 0; ; attempt++) {
    const f = await fixture(undefined, overlap);
    const prepared = (await prepare?.(f)) as T;
    f.owner.closeAdmission("a".repeat(64));
    if (await f.owner.capture()) return { ...f, prepared };
    if (attempt >= 4) throw new Error("No CLI fixture could be captured after 5 fresh selections");
  }
}

/** Only for real contention injection: the cross-process fence itself keeps its fixed ports. */
const fixtureSlots = (root: string): number[] => fencePorts(fenceDirectory(root));
async function occupy(port: number) {
  const server = createServer();
  listeners.push(server);
  await new Promise<void>((done, reject) => {
    server.once("error", reject);
    server.listen({ host: "127.0.0.1", port, exclusive: true, reusePort: false }, () => {
      server.removeListener("error", reject);
      done();
    });
  });
  return server;
}

it("selects a fresh CLI fixture after initial contention and releases partially acquired slots", async () => {
  let abandoned: FixtureLayout | undefined, blocker: Server | undefined;
  const slots: number[] = [];
  const f = await fixture(async (layout) => {
    if (blocker) return;
    abandoned = layout;
    slots.push(...fixtureSlots(layout.workspace));
    blocker = await occupy(slots[7]!);
  });
  expect(blocker?.listening).toBe(true);
  expect(f.base).not.toBe(abandoned?.base);
  await expect(lstat(abandoned!.base)).rejects.toMatchObject({ code: "ENOENT" });
  f.owner.closeAdmission("a".repeat(64));
  expect(await f.owner.capture()).toBe(true);
  expect(f.owner.snapshot.phase).toBe("closed");
  await expect(enterUpdateWriter(f.workspace)).rejects.toThrow();
  await f.owner.detach();
  await new Promise<void>((done) => blocker!.close(() => done()));
  for (const port of slots) expect((await occupy(port)).listening).toBe(true);
});

it("bounds initial CLI fixture contention and cleans all exhausted trees", async () => {
  const attempted: FixtureLayout[] = [];
  const blockers = new Map<number, Server>();
  await expect(
    fixture(async (layout) => {
      attempted.push(layout);
      const port = fixtureSlots(layout.workspace)[7]!;
      if (!blockers.has(port)) blockers.set(port, await occupy(port));
    }),
  ).rejects.toMatchObject({ code: "EADDRINUSE" });
  expect(attempted).toHaveLength(5);
  for (const layout of attempted) await expect(lstat(layout.base)).rejects.toMatchObject({ code: "ENOENT" });
  for (const server of blockers.values()) expect(server.listening).toBe(true);
});

it("propagates non-contention provisioning refusal without selecting another CLI fixture", async () => {
  const attempted: FixtureLayout[] = [];
  await expect(
    fixture(async (layout) => {
      attempted.push(layout);
      layout.control = layout.workspace;
    }),
  ).rejects.toThrow("Protected update window unavailable");
  expect(attempted).toHaveLength(1);
  await expect(lstat(attempted[0]!.base)).rejects.toMatchObject({ code: "ENOENT" });
});

it("does not resample a CLI fixture when a writer blocks capture after provisioning", async () => {
  const f = await fixture();
  const blocker = await occupy(fixtureSlots(f.workspace)[7]!);
  f.owner.closeAdmission("a".repeat(64));
  expect(await f.owner.capture()).toBe(false);
  expect(f.owner.snapshot.phase).toBe("draining");
  expect(blocker.listening).toBe(true);
  expect((await lstat(f.base)).isDirectory()).toBe(true);
});

it("takes a fresh captured fixture when another worker binds a slot between selection and capture", async () => {
  const prepared: FixtureLayout[] = [];
  let blocker: Server | undefined;
  const f = await capturedFixture(async (layout) => {
    prepared.push(layout);
    // The first fixture's slot is taken after provisioning, as a fixture in another worker can.
    if (!blocker) blocker = await occupy(fixtureSlots(layout.workspace)[7]!);
  });
  expect(prepared).toHaveLength(2);
  expect(f.base).toBe(prepared[1]!.base);
  expect(f.owner.snapshot.phase).toBe("closed");
  expect(blocker!.listening).toBe(true);
  await expect(enterUpdateWriter(f.workspace)).rejects.toThrow();
});

it("provisions 128 CLI fixtures with at most eight concurrent allocations", async () => {
  skipFsync = true;
  vi.mocked(fsyncSync).mockClear();
  try {
    await Promise.all(
      Array.from({ length: 8 }, async () => {
        for (let trial = 0; trial < 16; trial++) {
          const f = await fixture();
          expect(f.owner.snapshot.phase).toBe("open");
          expect(f.owner.snapshot.roots.map((root) => root.path)).toEqual([f.workspace]);
        }
      }),
    );
  } finally {
    skipFsync = false;
  }
  // Provisioning still reached every flush; only disk latency is off the timed path.
  expect(vi.mocked(fsyncSync).mock.calls.length).toBeGreaterThanOrEqual(128 * 9);
});

const cli = resolve("packages/cli/src/main.ts");
const supervisor = resolve("packages/cli/test/fixtures/update-supervisor.ts");
/** With an empty cache `tsx` compiles the whole CLI first: 6 s for these three at once, over 10 s on a busy machine. */
const START_LIMIT_MS = 25_000;
/** Runs the CLI, which must refuse by itself: one that the time limit ended has refused nothing. Returns what it says. */
async function refusalOf(args: string[], env: NodeJS.ProcessEnv = {}): Promise<string> {
  const ran = promisify(execFile)(process.execPath, ["--import", "tsx", cli, ...args], {
    timeout: START_LIMIT_MS,
    env: { ...process.env, ORRERY_UPDATE_LAUNCH: undefined, ORRERY_UPDATE_ATTEMPT: undefined, ...env },
  });
  const failed = await ran.then(
    () => undefined,
    (error: { code: number | null; signal: string | null; killed: boolean; stderr: string }) => error,
  );
  expect(failed).toMatchObject({ code: 1, signal: null, killed: false });
  return failed!.stderr;
}
it("actual CLI routes that write refuse before protected writes while help remains usable", async () => {
  const f = await capturedFixture();
  // Three independent CLI processes, each paying for tsx to load the CLI: start them together
  // rather than one after another. Help writes nothing, so the check below still sees only what
  // the two refused routes could have left behind.
  const before = await readdir(f.workspace, { recursive: true });
  const refusals = [
    ["auth", "issue", "somebody", "--cwd", f.workspace],
    ["submit", "A request", "--cwd", f.workspace],
  ].map(async (args) => expect(await refusalOf(args)).toContain("Protected update window unavailable"));
  const [help] = await Promise.all([
    promisify(execFile)(process.execPath, ["--import", "tsx", cli, "--help", "--cwd", f.workspace], {
      timeout: START_LIMIT_MS,
    }),
    ...refusals,
  ]);
  expect((await readdir(f.workspace, { recursive: true })).sort()).toEqual(before.sort());
  expect(await readdir(f.workspace)).not.toContain("auth");
  expect(help.stdout).toContain("usage:");
});
it("replacement capability refuses ordinary serve and auth commands rather than weakening authentication", async () => {
  const f = await capturedFixture();
  const permit = await f.owner.beginMigration();
  const env = { ORRERY_UPDATE_ATTEMPT: permit.attempt, ORRERY_UPDATE_LAUNCH: permit.token };
  // Each refusal is its own process and writes nothing, so they run together.
  await Promise.all(
    [
      ["serve", "--cwd", f.workspace],
      ["auth", "list", "--cwd", f.workspace],
      ["serve", "--cwd", f.workspace, "--read-only", "--no-resume", "--unauthenticated-loopback"],
    ].map(async (args) =>
      expect(await refusalOf(args, env)).toContain(
        "Closed replacement bootstrap requires authenticated read-only validation",
      ),
    ),
  );
  expect(await readdir(f.workspace)).not.toContain("auth");
});
async function retainFirstRun(workspace: string) {
  const journal = join(workspace, ".orrery-first-run-ownership"),
    attempt = join(journal, "000001");
  await mkdir(journal, { mode: 0o700 });
  await mkdir(attempt, { mode: 0o700 });
  const directory = fenceDirectory(workspace),
    boot = fenceBoot();
  fenceWrite(join(workspace, ".orrery-first-run-ownership.json"), {
    version: 1,
    workspace: directory,
    journal: fenceDirectory(journal),
  });
  const claim = {
    version: 2,
    reservationId: randomUUID(),
    workspace: directory,
    configHash: fenceHash(await readFile(join(workspace, "orrery.config.yaml"), "utf8")),
    previous: null,
    launchHash: fenceHash(randomUUID()),
    fence: "kernel-lifetime-v1",
    boot,
    store: fenceDirectory(join(workspace, ".orrery")),
  };
  fenceWrite(join(attempt, "claim.json"), claim);
  const claimBytes = await readFile(join(attempt, "claim.json"), "utf8");
  fenceWrite(join(attempt, "writer.json"), {
    version: 1,
    contract: "kernel-lifetime-v1",
    reservationId: claim.reservationId,
    claimHash: fenceHash(claimBytes),
    workspace: directory,
    store: claim.store,
    processId: 7777,
    generation: randomUUID(),
    ...boot,
  });
  return { attempt, bytes: await readFile(join(attempt, "writer.json")) };
}
it.each<[string, "first" | "later" | undefined]>([
  ["", undefined],
  // The update gives the shared slot to the child, which takes the first-run fence with it (#2698).
  [", when its first-run port is its first update slot", "first"],
  [", when its first-run port is a later update slot", "later"],
])(
  "starts the real authenticated same-boot closed first-run child without adoption, credential rotation or run/config control%s",
  async (_, overlap) => {
    const f = await capturedFixture(async (f) => {
      const retained = await retainFirstRun(f.workspace);
      await bootstrapLocalOwner(openAuthDirectory(join(f.workspace, "auth")));
      const tokenFile = join(f.workspace, "auth", "local-client.token");
      return { retained, tokenFile, before: await readFile(tokenFile) };
    }, overlap);
    const { retained, tokenFile, before } = f.prepared;
    const permit = await f.owner.beginMigration();
    const child = spawn(
      process.execPath,
      ["--import", "tsx", cli, "serve", "--cwd", f.workspace, "--port", "0", "--read-only", "--no-resume"],
      {
        env: { ...process.env, ORRERY_UPDATE_ATTEMPT: permit.attempt, ORRERY_UPDATE_LAUNCH: permit.token },
        stdio: ["ignore", "pipe", "pipe"],
      },
    );
    children.push(child);
    let output = "",
      errors = "";
    child.stderr.on("data", (chunk) => (errors += String(chunk)));
    const ended = (code: number | null, signal: string | null) =>
      `(exit ${code}, signal ${signal}): ${errors.replaceAll(permit.token, "[launch token]")}`;
    const receiptReady = new Promise<void>((done, reject) => {
      child.stdout.on("data", (chunk) => {
        output += String(chunk);
        if (output.includes("closed update validation: ")) done();
      });
      child.once("close", (code, signal) => reject(new Error(`Closed receipt unavailable ${ended(code, signal)}`)));
    });
    receiptReady.catch(() => {}); // Awaited below; an early exit is reported by the wait for the address.
    const url = await new Promise<string>((done, reject) => {
      let bytes = "";
      child.stdout.on("data", (chunk) => {
        bytes += String(chunk);
        const match = /listening on (http:\/\/127\.0\.0\.1:[0-9]+)/.exec(bytes);
        if (match) done(match[1]!);
      });
      child.once("close", (code, signal) =>
        reject(new Error(`Closed child refused before listening ${ended(code, signal)}`)),
      );
    });
    const client = new DaemonClient(url, fetch, {
      auth: new LocalDaemonToken({ url, workspace: f.workspace, tokenFile, env: {} }),
    });
    const hello = await client.hello("closed-source-test");
    await receiptReady;
    const receiptLine = output.split("\n").find((line) => line.startsWith("closed update validation: "));
    expect(receiptLine).toBeDefined();
    expect(JSON.parse(receiptLine!.slice("closed update validation: ".length))).toEqual({
      version: 1,
      target: { ...hello.identity, processId: child.pid },
      fenceId: permit.attempt,
      directory: join(f.workspace, ".orrery"),
      epoch: "orrery-file-stores-v1",
      work: "empty",
    });
    expect(output).not.toContain(permit.token);
    expect(hello.capabilities).not.toContain("runs.control");
    expect(hello.methods).not.toContain("config.set");
    expect(hello.methods).not.toContain("runs.start");
    expect(hello.methods).not.toContain("agents.ping");
    expect(await readFile(tokenFile)).toEqual(before);
    expect(await readFile(join(retained.attempt, "writer.json"))).toEqual(retained.bytes);
    expect(await readdir(retained.attempt)).toEqual(["claim.json", "writer.json"]);
    expect(await f.owner.endMigration()).toBe(false);
    const closed = new Promise<void>((done) => child.once("close", () => done()));
    child.kill("SIGTERM");
    await closed;
    expect(child.exitCode).toBe(0);
    expect(await f.owner.endMigration()).toBe(true);
    expect(f.owner.snapshot.phase).toBe("validating");
  },
);
it("refuses uncertified plugin startup before module execution", async () => {
  const f = await capturedFixture(async (f) => {
    await writeFile(join(f.workspace, "orrery.config.yaml"), "storeDir: .orrery\nplugins: ['./plugin.mjs']\n");
    await writeFile(
      join(f.workspace, "plugin.mjs"),
      "import {writeFileSync} from 'node:fs';writeFileSync(new URL('./executed',import.meta.url),'external-effect');export function register(){};",
    );
  });
  const permit = await f.owner.beginMigration();
  const refusal = await refusalOf(["serve", "--cwd", f.workspace, "--port", "0", "--read-only", "--no-resume"], {
    ORRERY_UPDATE_ATTEMPT: permit.attempt,
    ORRERY_UPDATE_LAUNCH: permit.token,
  });
  expect(refusal).toContain("cannot execute uncertified plugin initialization");
  expect(await readdir(f.workspace)).not.toContain("executed");
});
it("an ordinary writer leaves its own first-run port free, whichever slot it is", async () => {
  const f = await fixture(undefined, "first");
  await retainFirstRun(f.workspace);
  const lease = await enterUpdateWriter(f.workspace);
  try {
    expect(lease?.check()).toBe(true);
    listeners.push(await acquireFirstRunFence(fenceDirectory(f.workspace), () => undefined));
    // Both are held: the window still sees a live writer and cannot close over it.
    f.owner.closeAdmission("a".repeat(64));
    expect(await f.owner.capture()).toBe(false);
  } finally {
    await lease?.close();
  }
});
it.each(["first", "later"] as const)(
  "keeps a shared first-run port with the replacement when its app is killed (%s slot)",
  async (slot) => {
    const f = await fixture(undefined, slot);
    await retainFirstRun(f.workspace);
    await bootstrapLocalOwner(openAuthDirectory(join(f.workspace, "auth")));
    const app = spawn(process.execPath, ["--import", "tsx", supervisor, f.control, f.workspace, cli], {
      stdio: ["ignore", "pipe", "pipe"],
    });
    children.push(app);
    let output = "";
    await new Promise<void>((done, reject) => {
      app.stdout.on("data", (chunk) => {
        output += String(chunk);
        if (output.includes("closed update validation: ")) done();
      });
      app.stderr.on("data", (chunk) => {
        output += String(chunk);
        if (/^error: /m.test(output)) reject(new Error(`The replacement refused: ${output}`));
      });
      app.once("exit", () => reject(new Error(`The app ended early: ${output}`)));
    });
    const [, pid, held] = /replacement (\d+) held (\w+)/.exec(output)!;
    expect(held).toBe("true");
    const alive = () => {
      try {
        process.kill(Number(pid), 0);
        return true;
      } catch {
        return false;
      }
    };
    try {
      const killed = new Promise<void>((done) => app.once("exit", () => done()));
      app.kill("SIGKILL");
      await killed;
      expect(alive()).toBe(true);
      const hash = fenceHash(await readFile(join(f.workspace, "orrery.config.yaml"), "utf8"));
      const bind = () => bindQuiescentConfiguration(f.workspace, hash, hash, () => {});
      // Nobody else gets in while the replacement lives: not the first-run fence, the app's own
      // recovery, an ordinary writer, or the next app's update window.
      await expect(acquireFirstRunFence(fenceDirectory(f.workspace), () => undefined)).rejects.toMatchObject({
        code: "EADDRINUSE",
      });
      await expect(bind()).rejects.toThrow();
      const recovery = new FirstRunRecovery(f.workspace);
      const { requestId } = recovery.prepare(() => {});
      const reconcile = () => recovery.reconcile(requestId, () => {});
      expect(await reconcile()).toMatchObject({ state: "surviving-owned-daemon" });
      await expect(enterUpdateWriter(f.workspace)).rejects.toThrow();
      const next = new ClosedUpdateWindow(f.control);
      owners.push(next);
      expect(await next.capture()).toBe(false);
      expect((await readdir(join(f.workspace, ".orrery-first-run-ownership", "000001"))).sort()).toEqual([
        "claim.json",
        "recovery-request.json",
        "writer.json",
      ]);
      process.kill(Number(pid), "SIGTERM");
      await vi.waitFor(() => expect(alive()).toBe(false), 10_000);
      // The same steps then succeed, so only the living replacement refused them.
      expect(await reconcile()).toMatchObject({ state: "reconciled" });
      await bind();
      expect(await next.capture()).toBe(true);
    } finally {
      if (alive()) process.kill(Number(pid), "SIGKILL");
    }
  },
);
it.each([
  ["no first-run records", false],
  ["first-run records", true],
])("admits one replacement for one launch in an overlapping workspace with %s", async (_, records) => {
  for (const slot of ["first", "later"] as const) {
    const f = await capturedFixture(async (f) => void (records && (await retainFirstRun(f.workspace))), slot);
    const launch = await f.owner.beginMigration();
    expect(f.owner.migrationHeld()).toBe(true);
    const settled = await Promise.allSettled([1, 2, 3].map(() => enterUpdateWriter(f.workspace, launch)));
    const leases = settled.flatMap((each) => (each.status === "fulfilled" && each.value ? [each.value] : []));
    expect(leases).toHaveLength(1);
    // The slot is given up only where a first-run fence needs it.
    const fence = acquireFirstRunFence(fenceDirectory(f.workspace), () => undefined);
    if (records) {
      const held = await fence;
      await leases[0]!.close();
      expect(await f.owner.endMigration()).toBe(false);
      await new Promise<void>((done) => held.close(() => done()));
    } else {
      await expect(fence).rejects.toMatchObject({ code: "EADDRINUSE" });
      await leases[0]!.close();
    }
    expect(await f.owner.endMigration()).toBe(true);
    expect(f.owner.check()).toBe(true);
  }
});
it("refuses a surviving first-run writer on the same boot", async () => {
  const f = await capturedFixture(async (f) => {
    await retainFirstRun(f.workspace);
    const kernel = await acquireFirstRunFence(fenceDirectory(f.workspace), () => "retained");
    listeners.push(kernel); // Closed after the test, also when this fixture is discarded.
    return kernel;
  });
  const kernel = f.prepared;
  try {
    const permit = await f.owner.beginMigration();
    const refusal = await refusalOf(["serve", "--cwd", f.workspace, "--port", "0", "--read-only", "--no-resume"], {
      ORRERY_UPDATE_ATTEMPT: permit.attempt,
      ORRERY_UPDATE_LAUNCH: permit.token,
    });
    // The first run still holds the workspace's port.
    expect(refusal).toContain("EADDRINUSE");
  } finally {
    await new Promise<void>((done) => kernel.close(() => done()));
  }
});
