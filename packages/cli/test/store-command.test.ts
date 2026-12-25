/** `orrery store format | carry-forward | retries | sqlite` and the startup refusal that points to it (#566, #339, #897). */
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, describe, expect, it, vi } from "vitest";
import { admissionRetryFaults, OrreryError, silentLogger } from "@orrery/core";
import { Orchestrator } from "@orrery/engine";
import { bootstrap } from "../src/bootstrap.js";
import { storeCommand } from "../src/commands/store.js";
import {
  FileExecutionStore,
  FileRetryClaimStore,
  readStoreFormat,
  STORE_FORMAT_EPOCH,
  switchStoreToSqlite,
} from "@orrery/store";
import type { CommandContext } from "../src/commands/index.js";
import { STORE_FORMAT_ROW } from "../../app/test/windows-upgrade/store-format-row.js";

/** The opt-in an earlier draft of the switch read; the shipped command must ignore it. */
const OLD_OPT_IN = "ORRERY_IN_PLACE_SQLITE_SWITCH";

const dirs: string[] = [];
afterEach(() => {
  vi.restoreAllMocks();
});
afterAll(async () => {
  for (const d of dirs) await rm(d, { recursive: true, force: true });
});
function ctx(cwd: string, positionals: string[]): CommandContext & { lines: string[] } {
  const lines: string[] = [];
  return { cwd, flags: {}, positionals, out: (l) => lines.push(l), err: () => {}, lines };
}
const LOG =
  [
    {
      id: "evt_0",
      seq: 0,
      runId: "run_old",
      at: "2026-01-02T03:04:00.000Z",
      type: "run.created",
      payload: { workflowId: "tiny", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
    },
  ]
    .map((l) => JSON.stringify(l))
    .join("\n") + "\n";

describe("orrery store", () => {
  it("prints this version's store format on the row the Windows upgrade check parses", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-command-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    const format = ctx(dir, ["format"]);
    expect(await storeCommand(format)).toBe(0);
    // packages/app/test/windows-upgrade/store-upgrade.spec.ts reads the epoch with the same pattern.
    expect(STORE_FORMAT_ROW.exec(format.lines.join("\n"))?.[1]).toBe(STORE_FORMAT_EPOCH);
    // A release from before the rename, still the runner's Latest at first, prints the old label.
    expect(STORE_FORMAT_ROW.exec("this ORCA        7 (ORCA 0.8.0)")?.[1]).toBe("7"); // rename-keep: a pre-rename release's row
  });

  it("restores a Windows backup only with both paths, and only on Windows (#1797)", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-command-"));
    dirs.push(dir);
    // It never reads the config: a workspace that cannot be opened must not stop it.
    await writeFile(join(dir, "orrery.config.yaml"), "not: [valid", "utf8");
    for (const args of [["restore"], ["restore", "a.zip"], ["restore", "a.zip", "new", "extra"]])
      await expect(storeCommand(ctx(dir, args))).rejects.toMatchObject({
        code: "CONFIG_INVALID",
        message: expect.stringContaining("<backup.zip> <new folder>"),
      });
    const restore = storeCommand(ctx(dir, ["restore", "a.zip", "new"]));
    if (process.platform === "win32") await expect(restore).rejects.toMatchObject({ reason: "UNREADABLE" });
    else await expect(restore).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    expect(await readdir(dir)).toEqual(["orrery.config.yaml"]);
  });

  it("measures the admission retry journal without writing anything (#399)", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-command-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    const before = await readdir(dir);
    const retries = ctx(dir, ["retries"]);
    expect(await storeCommand(retries)).toBe(0);
    expect(JSON.parse(retries.lines.join("\n"))).toMatchObject({
      catalog: { total: 0, pending: false },
      claims: { total: 0 },
      quota: { maxClaimsPerWorkspace: 100_000, maxClaimsPerPrincipal: 10_000 },
    });
    expect(await readdir(dir)).toEqual(before);
    for (const args of [
      ["retries", "compact"],
      ["retries", "reclaim", "0"],
      ["retries", "reclaim", "5", "x", "y"],
    ])
      await expect(storeCommand(ctx(dir, args))).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    const reclaim = ctx(dir, ["retries", "reclaim", "10"]);
    if (process.platform === "win32") {
      // A replaced pointer is not proven durable on Windows yet, so reclaim refuses there.
      await expect(storeCommand(reclaim)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
      return;
    }
    await expect(storeCommand(ctx(dir, ["retries", "reclaim", "5", "x"]))).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    expect(await storeCommand(reclaim)).toBe(0);
    expect(JSON.parse(reclaim.lines.join("\n"))).toEqual({
      examined: 0,
      removed: 0,
      kept: 0,
      skipped: 0,
      remaining: false,
    });
  });

  it("compacts finished admissions whose run ended before the cutoff (#399 part 3)", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-command-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    for (const args of [
      ["retries", "compact", "x"],
      ["retries", "compact", "30", "0"],
      ["retries", "compact", "30", "5", "x", "y"],
    ])
      await expect(storeCommand(ctx(dir, args))).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    if (process.platform === "win32") {
      await expect(storeCommand(ctx(dir, ["retries", "compact", "30"]))).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
      });
      return;
    }
    // A store this Orrery has opened (format marker written), as any store with claims is.
    await bootstrap({ cwd: dir, logger: silentLogger });
    const storeDir = join(dir, ".orrery");
    const journal = new FileRetryClaimStore({
      storeDir,
      execution: new FileExecutionStore(storeDir),
      faults: admissionRetryFaults,
    });
    const ids: string[] = [];
    for (const runId of ["run_old", "run_recent", "run_running", "run_missing"]) {
      const value = { workflowId: "w", runId };
      const scope = { principalId: "p", workspaceId: "w", kind: "run.admit" } as const;
      const { record } = await journal.claim(scope, runId, value, JSON.stringify(value));
      const bound = { ...record, phase: "bound" as const, binding: { admissionId: `adm_${runId}` } };
      await journal.lock(record.operationId, () => journal.write(bound));
      await journal.lock(record.operationId, () =>
        journal.write({ ...bound, phase: "accepted", result: { state: "accepted", admissionId: "a", runId } }),
      );
      ids.push(record.operationId);
    }
    const day = 86_400_000;
    const summaries: Record<string, { status: string; completedAt?: string }> = {
      run_old: { status: "completed", completedAt: new Date(Date.now() - 40 * day).toISOString() },
      run_recent: { status: "failed", completedAt: new Date(Date.now() - 2 * day).toISOString() },
      run_running: { status: "running" },
    };
    vi.spyOn(Orchestrator.prototype, "getSummary").mockImplementation(async (runId: string) => {
      const summary = summaries[runId];
      if (!summary) throw new OrreryError("RUN_NOT_FOUND", "no such run");
      return { id: runId, ...summary } as never;
    });
    const compact = ctx(dir, ["retries", "compact", "30"]);
    expect(await storeCommand(compact)).toBe(0);
    expect(JSON.parse(compact.lines.join("\n"))).toEqual({
      examined: 4,
      compacted: 1,
      kept: 3,
      skipped: 0,
      remaining: false,
    });
    expect(await journal.read(ids[0]!)).toBeUndefined();
    expect(await journal.tombstone(ids[0]!)).toMatchObject({ receipt: { runId: "run_old" } });
    for (const id of ids.slice(1)) expect(await journal.read(id)).toMatchObject({ phase: "accepted" });
  });

  it("refuses an older store at startup until carry-forward converts it", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-command-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    await mkdir(join(dir, ".orrery", "runs"), { recursive: true });
    await writeFile(join(dir, ".orrery", "runs", "run_old.jsonl"), LOG);

    await expect(bootstrap({ cwd: dir, logger: silentLogger })).rejects.toMatchObject({
      code: "STORE_FORMAT",
      details: { reason: "CARRYOVER_REQUIRED" },
    });
    const format = ctx(dir, ["format"]);
    expect(await storeCommand(format)).toBe(1);
    expect(format.lines.join("\n")).toContain("orrery store carry-forward");

    const carry = ctx(dir, ["carry-forward"]);
    expect(await storeCommand(carry)).toBe(0);
    expect(carry.lines[0]).toMatch(/^carried .* forward from unmarked to .*; backup in .*format-backups/);
    expect(await readFile(join(dir, ".orrery", "runs", "run_old.jsonl"), "utf8")).toBe(LOG);
    await bootstrap({ cwd: dir, logger: silentLogger });
    const again = ctx(dir, ["carry-forward"]);
    expect(await storeCommand(again)).toBe(0);
    expect(again.lines[0]).toContain("nothing to do");
  });

  it("refuses to carry forward a desktop app's own store, whose write fence it cannot hold (#897)", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-command-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    await mkdir(join(dir, ".orrery", "runs"), { recursive: true });
    await writeFile(join(dir, ".orrery", "runs", "run_old.jsonl"), LOG);
    // The app's first-run ownership journal marks the workspace as the app's.
    await mkdir(join(dir, ".orrery-first-run-ownership"), { mode: 0o700 });
    await expect(storeCommand(ctx(dir, ["carry-forward"]))).rejects.toMatchObject({
      code: "STORE_FORMAT",
      details: { reason: "APP_OWNED" },
    });
    expect(await readdir(join(dir, ".orrery"))).toEqual(["runs"]);
    expect(await readFile(join(dir, ".orrery", "runs", "run_old.jsonl"), "utf8")).toBe(LOG);
  });

  it("sqlite import, verify, backup and restore round-trip a store's metadata", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-sqlite-command-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    await mkdir(join(dir, ".orrery", "runs"), { recursive: true });
    await writeFile(join(dir, ".orrery", "runs", "run_old.jsonl"), LOG);

    const imported = ctx(dir, ["sqlite", "import"]);
    expect(await storeCommand(imported)).toBe(0);
    expect(imported.lines.join("\n")).toContain("runs       1 (1 new events)");
    const verify = ctx(dir, ["sqlite", "verify"]);
    expect(await storeCommand(verify)).toBe(0);
    expect(verify.lines.at(-1)).toBe("ok");

    const backup = join(dir, "metadata-backup.sqlite");
    expect(await storeCommand(ctx(dir, ["sqlite", "backup", backup]))).toBe(0);
    const fresh = await mkdtemp(join(tmpdir(), "orrery-store-sqlite-restore-"));
    dirs.push(fresh);
    await writeFile(join(fresh, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    expect(await storeCommand(ctx(fresh, ["sqlite", "restore", backup]))).toBe(0);
    const restored = ctx(fresh, ["sqlite", "verify"]);
    expect(await storeCommand(restored)).toBe(0);
    expect(restored.lines.find((l) => l.startsWith("counts"))).toContain("runs 1, events 1");
    await expect(storeCommand(ctx(dir, ["sqlite", "nope"]))).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("sqlite switch is not offered yet, and changes nothing", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-sqlite-switch-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    (await bootstrap({ cwd: dir, logger: silentLogger })).orchestrator.stores.close?.();
    const before = (await readdir(join(dir, ".orrery"))).sort();
    const saved = process.env[OLD_OPT_IN];
    // Including the opt-in an earlier draft read: the shipped command has none.
    for (const value of [undefined, "unenforced", "1"]) {
      if (value === undefined) delete process.env[OLD_OPT_IN];
      else process.env[OLD_OPT_IN] = value;
      try {
        await expect(storeCommand(ctx(dir, ["sqlite", "switch"]))).rejects.toMatchObject({
          code: "STORE_FORMAT",
          details: { reason: "SWITCH_REFUSED" },
        });
      } finally {
        if (saved === undefined) delete process.env[OLD_OPT_IN];
        else process.env[OLD_OPT_IN] = saved;
      }
    }
    expect((await readdir(join(dir, ".orrery"))).sort()).toEqual(before);
  });

  // The release check's opt-in (tools/legacy-fence), Linux only.
  // The store package's switch (what tools/legacy-fence/switch.js runs), seen from the CLI side.
  it.runIf(process.platform !== "win32")(
    "a store switched by the store package opens on SQLite in the daemon and the CLI from then on",
    async () => {
      const dir = await mkdtemp(join(tmpdir(), "orrery-store-sqlite-switch-"));
      dirs.push(dir);
      await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
      // Opened once on files (stamps the current format), then given a run.
      (await bootstrap({ cwd: dir, logger: silentLogger })).orchestrator.stores.close?.();
      await mkdir(join(dir, ".orrery", "runs"), { recursive: true });
      await writeFile(join(dir, ".orrery", "runs", "run_old.jsonl"), LOG);
      const before = ctx(dir, ["format"]);
      expect(await storeCommand(before)).toBe(0);
      expect(before.lines).toContain("metadata         files");
      expect(await switchStoreToSqlite(join(dir, ".orrery"), { appVersion: "0.8.0" })).toMatchObject({
        status: "switched",
      });
      // What a released Orrery opens first is a marker now, not the run log it would write to.
      expect((await readFile(join(dir, ".orrery", "runs"), "utf8")).startsWith("{")).toBe(true);
      const after = ctx(dir, ["format"]);
      expect(await storeCommand(after)).toBe(0);
      expect(after.lines).toContain("metadata         SQLite (metadata.sqlite)");
      expect(after.lines.at(-1)).toContain("opens in place");

      // The run log is no longer on disk at all: the daemon has the run from SQLite.
      const app = await bootstrap({ cwd: dir, logger: silentLogger });
      expect(app.orchestrator.stores.capabilities?.backend).toBe("sqlite");
      expect((await app.orchestrator.stores.events.read("run_old")).map((e) => e.type)).toEqual(["run.created"]);
      app.orchestrator.stores.close?.();

      // Nothing to import from files any more.
      await expect(storeCommand(ctx(dir, ["sqlite", "import"]))).rejects.toMatchObject({ code: "CONFIG_INVALID" });

      // Its database lost: startup refuses instead of starting on an empty one.
      for (const name of await readdir(join(dir, ".orrery")))
        if (name.startsWith("metadata.sqlite")) await rm(join(dir, ".orrery", name));
      await expect(bootstrap({ cwd: dir, logger: silentLogger })).rejects.toMatchObject({
        code: "STORE_FORMAT",
        details: { reason: "METADATA_MISSING" },
      });
      expect((await readdir(join(dir, ".orrery"))).filter((n) => n.startsWith("metadata.sqlite"))).toEqual([]);
    },
  );

  it("refuses to switch a desktop app's own store, whose write fence it cannot hold", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-sqlite-switch-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    await mkdir(join(dir, ".orrery", "runs"), { recursive: true });
    await writeFile(join(dir, ".orrery", "runs", "run_old.jsonl"), LOG);
    await mkdir(join(dir, ".orrery-first-run-ownership"), { mode: 0o700 });
    await expect(storeCommand(ctx(dir, ["sqlite", "switch"]))).rejects.toMatchObject({
      code: "STORE_FORMAT",
      details: { reason: "APP_OWNED" },
    });
    expect(await readdir(join(dir, ".orrery"))).toEqual(["runs"]);
  });

  /** A workspace on files with one run, opened once (stamped), and its config file's text. */
  async function fileWorkspace(config: { name: string; text: string } | undefined) {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-convert-"));
    dirs.push(dir);
    if (config) await writeFile(join(dir, config.name), config.text, "utf8");
    (await bootstrap({ cwd: dir, logger: silentLogger })).orchestrator.stores.close?.();
    await mkdir(join(dir, ".orrery", "runs"), { recursive: true });
    await writeFile(join(dir, ".orrery", "runs", "run_old.jsonl"), LOG);
    return dir;
  }

  it.runIf(process.platform !== "win32")(
    "sqlite convert puts a SQLite store of its own in use, keeping the config's comments, and leaves the old one as it was",
    async () => {
      const text = "# my workspace\nversion: 1 # keep\nworkflows: []\ntemplates: []\n";
      const dir = await fileWorkspace({ name: "orrery.config.yaml", text });
      const oldLog = await readFile(join(dir, ".orrery", "runs", "run_old.jsonl"), "utf8");
      const converted = ctx(dir, ["sqlite", "convert"]);
      expect(await storeCommand(converted)).toBe(0);
      expect(converted.lines[0]).toBe(
        `converted ${join(dir, ".orrery")} into ${join(dir, ".orrery-sqlite")} (SQLite metadata)`,
      );
      const config = await readFile(join(dir, "orrery.config.yaml"), "utf8");
      expect(config).toContain("# my workspace");
      expect(config).toContain("version: 1 # keep");
      expect(config).toContain("storeDir: .orrery-sqlite");
      // The old store: still on files, its run log where it was.
      expect(await readFile(join(dir, ".orrery", "runs", "run_old.jsonl"), "utf8")).toBe(oldLog);
      expect((await readStoreFormat(join(dir, ".orrery")))?.epoch).not.toContain("sqlite");

      const format = ctx(dir, ["format"]);
      expect(await storeCommand(format)).toBe(0);
      expect(format.lines).toContain(`store            ${join(dir, ".orrery-sqlite")}`);
      expect(format.lines).toContain("metadata         SQLite (metadata.sqlite)");
      expect(format.lines).toContain(`converted from   ${join(dir, ".orrery")} (unchanged since)`);
      const app = await bootstrap({ cwd: dir, logger: silentLogger });
      expect(app.orchestrator.stores.capabilities?.backend).toBe("sqlite");
      expect((await app.orchestrator.stores.events.read("run_old")).map((e) => e.type)).toEqual(["run.created"]);
      app.orchestrator.stores.close?.();

      // A released Orrery still running on the old store writes there: reported, not merged.
      await writeFile(join(dir, ".orrery", "runs", "run_late.jsonl"), LOG.replaceAll("run_old", "run_late"));
      const after = ctx(dir, ["format"]);
      await storeCommand(after);
      expect(after.lines.find((l) => l.startsWith("converted from"))).toContain("CHANGED since");
      // And converting again has nothing to do.
      const again = ctx(dir, ["sqlite", "convert"]);
      expect(await storeCommand(again)).toBe(0);
      expect(again.lines[0]).toContain("nothing to do");
    },
  );

  it.runIf(process.platform !== "win32")("sqlite convert rewrites a JSON config", async () => {
    const json = await fileWorkspace({ name: "orrery.config.json", text: '{"version":1,"workflows":[]}' });
    expect(await storeCommand(ctx(json, ["sqlite", "convert"]))).toBe(0);
    expect(JSON.parse(await readFile(join(json, "orrery.config.json"), "utf8"))).toEqual({
      version: 1,
      workflows: [],
      storeDir: ".orrery-sqlite",
    });
    const app = await bootstrap({ cwd: json, logger: silentLogger });
    expect(app.orchestrator.stores.capabilities?.backend).toBe("sqlite");
    app.orchestrator.stores.close?.();
  });

  it("refuses to convert, before copying anything, without exactly one config", async () => {
    // None: a config is never created, since it could not be taken back.
    const bare = await fileWorkspace(undefined);
    const before = (await readdir(bare)).sort();
    await expect(storeCommand(ctx(bare, ["sqlite", "convert"]))).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("no Orrery config"),
    });
    expect((await readdir(bare)).sort()).toEqual(before);

    // Two: which one an Orrery opens depends on how it is started.
    const two = await fileWorkspace({ name: "orrery.config.yaml", text: "version: 1\nworkflows: []\ntemplates: []\n" });
    await writeFile(join(two, "orrery.config.json"), '{"version":1}', "utf8");
    const both = (await readdir(two)).sort();
    await expect(storeCommand(ctx(two, ["sqlite", "convert"]))).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("orrery.config.json"),
    });
    expect((await readdir(two)).sort()).toEqual(both);
    expect(await readFile(join(two, "orrery.config.yaml"), "utf8")).not.toContain("sqlite");
  });

  it("a daemon asked to switch in place outside the app's own workspace starts on files", async () => {
    const dir = await fileWorkspace({ name: "orrery.config.yaml", text: "version: 1\nworkflows: []\ntemplates: []\n" });
    process.env.ORRERY_STORE_SWITCH = `sqlite:${"a".repeat(64)}`;
    try {
      const app = await bootstrap({ cwd: dir, logger: silentLogger });
      expect(process.env.ORRERY_STORE_SWITCH).toBeUndefined();
      expect(app.storeSwitch).toMatchObject({ status: "refused", reason: "SWITCH_REFUSED" });
      // Reported in hello: on files, and no switch offered outside the app's own workspace.
      expect(app.storeStatus).toMatchObject({
        backend: "file",
        sqliteSwitch: "unavailable",
        lastSwitch: { status: "refused", reason: "SWITCH_REFUSED" },
      });
      expect(app.orchestrator.stores.capabilities?.backend).toBe("file");
      app.orchestrator.stores.close?.();
      // A switch back to files asked of a store already on files: nothing to do, nothing run.
      process.env.ORRERY_STORE_SWITCH = `files:${"a".repeat(64)}`;
      const back = await bootstrap({ cwd: dir, logger: silentLogger });
      expect(process.env.ORRERY_STORE_SWITCH).toBeUndefined();
      expect(back.storeSwitch).toBeUndefined();
      expect(back.storeStatus).toEqual({ backend: "file", sqliteSwitch: "unavailable", filesSwitch: "unavailable" });
      back.orchestrator.stores.close?.();
    } finally {
      delete process.env.ORRERY_STORE_SWITCH;
    }
  });

  it("refuses to convert a desktop app's own store, and changes nothing", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-store-convert-"));
    dirs.push(dir);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    await mkdir(join(dir, ".orrery", "runs"), { recursive: true });
    await mkdir(join(dir, ".orrery-first-run-ownership"), { mode: 0o700 });
    await expect(storeCommand(ctx(dir, ["sqlite", "convert"]))).rejects.toMatchObject({
      code: "STORE_FORMAT",
      details: { reason: "APP_OWNED" },
    });
    expect((await readdir(dir)).sort()).toEqual([".orrery", ".orrery-first-run-ownership", "orrery.config.yaml"]);
  });
});
