/**
 * `orrery store ...` - the store's own format (#566).
 *
 *   store format                 print the store's recorded format and what this Orrery would do
 *   store carry-forward          convert an older-format store, with every other Orrery stopped
 *   store restore <backup.zip> <new folder>  restore a Windows format backup as a new store (#1797)
 *   store sqlite convert         convert the store into a SQLite store of its own beside it, and use that (#339)
 *   store sqlite switch          switch the store to SQLite in place: always refused (#339)
 *   store sqlite import          mirror the file-backed metadata into <store>/metadata.sqlite (#339)
 *   store sqlite backup <file>   a consistent copy of the SQLite metadata, taken while it is in use
 *   store sqlite restore <file>  put a backup in place in a store that has no SQLite metadata
 *   store sqlite verify          integrity, sequence gaps and artifact references; exit 1 on a problem
 *   store retries                measure the admission retry journal (#399); read-only, changes nothing
 *   store retries reclaim [n] [next]  remove up to n retry snapshots no pointer names (#399 part 2);
 *                                pass the printed `next` to continue (not on Windows yet)
 *   store retries compact <days> [n] [next]  compact up to n finished admissions whose run ended
 *                                more than <days> days ago to tombstones (#399 part 3); their keys
 *                                then answer RETRY_EXPIRED (not on Windows yet)
 *
 * Ordinary startup never converts a store from an older format; it refuses with
 * STORE_FORMAT / CARRYOVER_REQUIRED and points here. `carry-forward` is the explicit, offline
 * step: it backs the whole store up into `format-backups/`, confirms nothing else wrote
 * meanwhile and that this Orrery can read everything, and only then stamps the current format.
 *
 * A store runs on the backend its format marker records (store-backend.ts). `import` builds a
 * SQLite database beside the files, as often as wanted, and the files stay the authority;
 * `convert` copies the store into `<store>-sqlite`, makes SQLite the authority there and names it
 * in the config, leaving the file store as it was (store-convert.ts); `switch`, the same in
 * place, always refuses (`refuseInPlaceSwitch`).
 */
import { readFile } from "node:fs/promises";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { admissionRetryFaults, OrreryError } from "@orrery/core";
import {
  backupSqliteMetadata,
  FileExecutionStore,
  FileRetryClaimStore,
  CONVERTED_STORE_SUFFIX,
  convertedSourceChanged,
  convertedStoreDir,
  convertStoreToSqlite,
  recordedStoreBackend,
  carryStoreForward,
  enterStoreFormat,
  holdStoreWriter,
  importFileMetadata,
  readStoreFormat,
  restoreFormatBackup,
  restoreSqliteMetadata,
  STORE_FORMAT_EPOCH,
  StoreFormatError,
  verifySqliteMetadata,
} from "@orrery/store";
import { assertNoUnownedFirstRunMutation } from "@orrery/protocol/first-run-fence";
import { bootstrap, loadConfig } from "../bootstrap.js";
import { readOrreryVersion } from "../version.js";
import { configRevision, otherConfigs, writeConfigStoreDir } from "../config-store-dir.js";
import { storePrivacy } from "../store-privacy.js";
import type { CommandContext } from "./index.js";

export async function storeCommand(ctx: CommandContext): Promise<number> {
  const [sub = "format"] = ctx.positionals;
  // Before the config is read: it needs none, and a store that cannot be opened must not stop it.
  if (sub === "restore") return restoreCommand(ctx);
  const { config, configDir, configFile } = await loadConfig(ctx.cwd, ctx.configPath);
  const storeDir = resolve(configDir, config.storeDir);
  switch (sub) {
    case "format": {
      const marker = await readStoreFormat(storeDir);
      ctx.out(`store            ${storeDir}`);
      ctx.out(`recorded format  ${marker ? `${marker.epoch} (written by Orrery ${marker.writtenBy})` : "none"}`);
      ctx.out(`this Orrery        ${STORE_FORMAT_EPOCH} (Orrery ${readOrreryVersion()})`);
      ctx.out(`metadata         ${recordedStoreBackend(storeDir) === "sqlite" ? "SQLite (metadata.sqlite)" : "files"}`);
      const converted = await convertedSourceChanged(storeDir);
      if (converted)
        ctx.out(
          `converted from   ${converted.source}${
            !converted.present
              ? " (no longer there)"
              : converted.changed
                ? " (CHANGED since: an older Orrery wrote there after the conversion, and that is not in this store)"
                : " (unchanged since)"
          }`,
        );
      try {
        const outcome = await enterStoreFormat(storeDir, { appVersion: readOrreryVersion(), mode: "read" });
        ctx.out(
          `on startup       ${outcome.status === "current" ? "opens in place" : `${outcome.status}: stamps the current format`}`,
        );
      } catch (error) {
        ctx.out(`on startup       refused: ${(error as Error).message}`);
        return 1;
      }
      return 0;
    }
    case "carry-forward": {
      refuseAppOwned(configDir, storeDir);
      const privacy = storePrivacy();
      const outcome = await carryStoreForward(storeDir, {
        appVersion: readOrreryVersion(),
        ...(privacy ? { privacy } : {}),
      });
      if (outcome.status === "carried")
        ctx.out(`carried ${storeDir} forward from ${outcome.from} to ${outcome.epoch}; backup in ${outcome.backup}`);
      else ctx.out(`${storeDir} is already in store format ${outcome.epoch}; nothing to do`);
      return 0;
    }
    case "retries": {
      if (ctx.positionals[1] === "compact") return compactCommand(ctx, storeDir, config.admissionRetry ?? {});
      const [, action, limit, after, ...extra] = ctx.positionals;
      if (extra.length || (action === undefined ? limit !== undefined : action !== "reclaim"))
        throw new OrreryError(
          "CONFIG_INVALID",
          "store retries expects nothing (measure), reclaim [limit] [next], or compact <days> [limit] [next]",
        );
      if (limit !== undefined && !/^[1-9][0-9]*$/.test(limit))
        throw new OrreryError("CONFIG_INVALID", "store retries reclaim: limit must be a positive integer");
      const journal = new FileRetryClaimStore({
        storeDir,
        execution: new FileExecutionStore(storeDir),
        faults: admissionRetryFaults,
        limits: config.admissionRetry ?? {},
      });
      // `reclaim` (#399 part 2) removes only snapshots no pointer names; it is safe while a daemon
      // runs, because it judges each one under the journal's own locks.
      ctx.out(
        JSON.stringify(
          action === "reclaim"
            ? await journal.reclaim({
                ...(limit === undefined ? {} : { limit: Number(limit) }),
                ...(after === undefined ? {} : { after }),
              })
            : await journal.retention(),
          null,
          2,
        ),
      );
      return 0;
    }
    case "sqlite":
      if (ctx.positionals[1] === "convert") return convertCommand(ctx, { configDir, configFile, raw: config.storeDir });
      return sqliteCommand(ctx, configDir, storeDir);
    default:
      throw new OrreryError(
        "CONFIG_INVALID",
        `unknown store subcommand '${sub}' (format | carry-forward | restore | retries | sqlite)`,
      );
  }
}

/**
 * `store restore <backup.zip> <new folder>` (#1797): a Windows format backup, restored as a new
 * store whose every entry is verified private before it is there to open. It changes no existing
 * store and no config; the person points the older Orrery at the new folder.
 */
async function restoreCommand(ctx: CommandContext): Promise<number> {
  const [, archive, destination, ...extra] = ctx.positionals;
  if (!archive || !destination || extra.length)
    throw new OrreryError("CONFIG_INVALID", "store restore expects <backup.zip> <new folder>");
  const privacy = storePrivacy();
  if (!privacy)
    throw new OrreryError(
      "NOT_SUPPORTED",
      "store restore restores a Windows backup, on Windows. On Linux and macOS a backup is a folder in format-backups/: stop Orrery and copy it into the store's place. Nothing was restored.",
    );
  const restored = await restoreFormatBackup(resolve(ctx.cwd, archive), resolve(ctx.cwd, destination), {
    appVersion: readOrreryVersion(),
    privacy,
  });
  ctx.out(
    `restored ${restored.files} files into ${restored.storeDir}; the backup and its store were left as they were`,
  );
  ctx.out(
    `the restored store is as it was on ${restored.createdAt}, ${
      restored.from === "unmarked" ? "from before stores recorded their format" : `in store format ${restored.from}`
    }`,
  );
  ctx.out("open it with the Orrery version you are going back to, and keep the backup until that works");
  return 0;
}

/**
 * `store sqlite convert` (#339): the workspace's file store, converted into a SQLite store of its
 * own beside it (store-convert.ts), which the config then names. The file store is left as it
 * was, for any older Orrery still running against it.
 */
async function convertCommand(
  ctx: CommandContext,
  workspace: { configDir: string; configFile: string | undefined; raw: string },
): Promise<number> {
  const storeDir = resolve(workspace.configDir, workspace.raw);
  refuseAppOwned(workspace.configDir, storeDir);
  // The new store is put in use by editing the workspace's one config, before anything is copied.
  // A config is never created: it would be in use before it could be checked, and nothing could
  // take it back.
  const configFile = workspace.configFile;
  if (!configFile)
    throw new OrreryError(
      "CONFIG_INVALID",
      `no Orrery config names ${storeDir}: add ${join(workspace.configDir, "orrery.config.yaml")} (with \`version: 1\`) and run the conversion again. Nothing was changed.`,
    );
  const others = await otherConfigs(configFile);
  if (others.length)
    throw new OrreryError(
      "CONFIG_INVALID",
      `${configFile} has ${others.join(", ")} beside it, so which config an Orrery opens depends on how it is started: keep one and run the conversion again. Nothing was changed.`,
    );
  // The config names the new store the way it named the old one: relative stays relative.
  const raw = isAbsolute(workspace.raw)
    ? convertedStoreDir(workspace.raw)
    : join(dirname(workspace.raw), `${basename(workspace.raw)}${CONVERTED_STORE_SUFFIX}`);
  if (resolve(workspace.configDir, raw) !== convertedStoreDir(storeDir))
    throw new OrreryError("CONFIG_INVALID", `cannot name the converted store of ${storeDir} in the config (${raw})`);
  // The config as it is now, which must still name this store: publication is conditional on it.
  const revision = configRevision(await readFile(configFile, "utf8"));
  const privacy = storePrivacy();
  let written: string | undefined;
  const outcome = await convertStoreToSqlite(storeDir, {
    appVersion: readOrreryVersion(),
    ...(privacy ? { privacy } : {}),
    publish: async () => {
      written = await writeConfigStoreDir(configFile, workspace.configDir, raw, {
        revision,
        source: storeDir,
      });
    },
  });
  if (outcome.status === "current") {
    ctx.out(`${storeDir} already keeps its metadata in SQLite; nothing to do`);
    return 0;
  }
  ctx.out(
    `${outcome.status === "finished" ? "finished converting" : "converted"} ${storeDir} into ${outcome.convertedDir} (SQLite metadata)`,
  );
  ctx.out(`${written} now names ${raw} as the store; ${storeDir} was left exactly as it was`);
  ctx.out(
    "Orrery 0.7.0 and earlier refuse the new store. One still running keeps using the old one, and what it writes there is not in the new store: `orrery store format` says if that happened",
  );
  return 0;
}

/**
 * The in-place switch is not offered (#339): the legacy fence turns away a released Orrery that
 * starts after it, but nothing makes one that is already running (an idle daemon, a command
 * between two writes) stop, and released versions leave no trace of themselves to check for. So
 * the shipped command refuses, always; the release check of the fence switches through its own
 * entry point (tools/legacy-fence/switch.js), which is not shipped.
 */
function refuseInPlaceSwitch(storeDir: string): never {
  throw new StoreFormatError(
    "SWITCH_REFUSED",
    "Switching a workspace to SQLite in place is not available: Orrery 0.7.0 and earlier do not register as the store's writers, so this Orrery cannot make sure none of them is still running against it. Use `orrery store sqlite convert`, which converts into a new store and leaves this one as it is. Nothing was changed.",
    storeDir,
  );
}

async function sqliteCommand(ctx: CommandContext, configDir: string, storeDir: string): Promise<number> {
  const [, action, file] = ctx.positionals;
  const needFile = () => {
    if (!file) throw new OrreryError("CONFIG_INVALID", `store sqlite ${action} needs a file path`);
    return resolve(ctx.cwd, file);
  };
  switch (action) {
    case "switch":
      refuseAppOwned(configDir, storeDir);
      return refuseInPlaceSwitch(storeDir);
    case "import": {
      if (recordedStoreBackend(storeDir) === "sqlite")
        throw new OrreryError(
          "CONFIG_INVALID",
          `${storeDir} already runs on SQLite metadata; its file metadata is no longer current, so there is nothing to import`,
        );
      // A maintenance writer like any other: refused while a switch runs, and seen by one.
      const hold = holdStoreWriter(storeDir, { appVersion: readOrreryVersion(), purpose: "store sqlite import" });
      let report: Awaited<ReturnType<typeof importFileMetadata>>;
      try {
        report = await importFileMetadata(storeDir);
      } finally {
        hold.release();
      }
      const docs = Object.entries(report.documents)
        .map(([name, n]) => `${name} ${n}`)
        .join(", ");
      ctx.out(`imported into ${storeDir}/metadata.sqlite`);
      ctx.out(`documents  ${docs}`);
      ctx.out(`runs       ${report.runs} (${report.eventsImported} new events)`);
      ctx.out(`plans      ${report.plans} (${report.planEventsImported} new journal events)`);
      ctx.out(`artifacts  ${report.artifacts}`);
      return 0;
    }
    case "backup": {
      const { file: written, bytes } = await backupSqliteMetadata(storeDir, needFile());
      ctx.out(`backed up SQLite metadata to ${written} (${bytes} bytes)`);
      ctx.out("artifact blobs, execution records, workflows, claims and leases are files: back them up as files");
      return 0;
    }
    case "restore": {
      const hold = holdStoreWriter(storeDir, { appVersion: readOrreryVersion(), purpose: "store sqlite restore" });
      let restored: string, schema: number;
      try {
        ({ file: restored, schema } = await restoreSqliteMetadata(needFile(), storeDir));
      } finally {
        hold.release();
      }
      ctx.out(`restored ${restored} (schema ${schema}); run 'orrery store sqlite verify' next`);
      return 0;
    }
    case "verify": {
      const report = await verifySqliteMetadata(storeDir);
      ctx.out(`integrity  ${report.integrity.join("; ")}`);
      ctx.out(`schema     ${report.schema}`);
      ctx.out(
        `counts     ${Object.entries(report.documents)
          .map(([name, n]) => `${name} ${n}`)
          .join(
            ", ",
          )}; runs ${report.runs}, events ${report.events}; plans ${report.plans}, journal ${report.planEvents}; artifacts ${report.artifacts}`,
      );
      if (report.unreferencedBlobs.length)
        ctx.out(
          `note       ${report.unreferencedBlobs.length} blob(s) no artifact references (interrupted puts; not deleted)`,
        );
      for (const problem of report.problems) ctx.out(`problem    ${problem.kind} ${JSON.stringify(problem.detail)}`);
      ctx.out(report.ok ? "ok" : `${report.problems.length} problem(s)`);
      return report.ok ? 0 : 1;
    }
    default:
      throw new OrreryError(
        "CONFIG_INVALID",
        `unknown store sqlite action '${action ?? ""}' (switch | import | backup <file> | restore <file> | verify)`,
      );
  }
}

/**
 * The desktop app's own workspaces are written only by the daemon the app launches, which holds
 * the workspace's first-run writer fence. This command cannot hold that fence, and the format
 * lock does not keep that daemon out, so it refuses there: the app carries its store forward
 * itself on the first start after an update (#897).
 */
function refuseAppOwned(configDir: string, storeDir: string): void {
  for (const path of [configDir, storeDir])
    try {
      assertNoUnownedFirstRunMutation(path);
    } catch {
      throw new StoreFormatError(
        "APP_OWNED",
        `${storeDir} belongs to the Orrery desktop app, which carries it forward itself after an update. This command cannot hold the app's write fence, so it changed nothing.`,
        storeDir,
      );
    }
}

/**
 * `store retries compact <days> [limit] [next]` (#399 part 3). A claim qualifies only when the
 * store says it is a finished admission and its run is over (completed, failed or cancelled)
 * and ended more than `days` days ago. There is no default age: the operator names one.
 */
async function compactCommand(
  ctx: CommandContext,
  storeDir: string,
  limits: Partial<{ maxClaimsPerWorkspace: number; maxClaimsPerPrincipal: number }>,
): Promise<number> {
  const [, , days, limit, after, ...extra] = ctx.positionals;
  if (extra.length || days === undefined || !/^[0-9]+$/.test(days))
    throw new OrreryError("CONFIG_INVALID", "store retries compact expects <days> [limit] [next]");
  if (limit !== undefined && !/^[1-9][0-9]*$/.test(limit))
    throw new OrreryError("CONFIG_INVALID", "store retries compact: limit must be a positive integer");
  const app = await bootstrap({ cwd: ctx.cwd, ...(ctx.configPath ? { configPath: ctx.configPath } : {}) });
  const cutoff = app.orchestrator.clock.now() - Number(days) * 86_400_000;
  const journal = new FileRetryClaimStore({
    storeDir,
    execution: app.orchestrator.stores.execution,
    faults: admissionRetryFaults,
    limits,
  });
  const result = await journal.compactOld({
    ...(limit === undefined ? {} : { limit: Number(limit) }),
    ...(after === undefined ? {} : { after }),
    check: async (record) => {
      const runId = (record.result as { runId?: unknown } | undefined)?.runId;
      if (typeof runId !== "string") return false;
      let summary: Awaited<ReturnType<typeof app.orchestrator.getSummary>>;
      try {
        summary = await app.orchestrator.getSummary(runId);
      } catch {
        // A run this store cannot show is kept: compaction never acts on a guess.
        return false;
      }
      return (
        ["completed", "failed", "cancelled"].includes(summary.status) &&
        summary.completedAt !== undefined &&
        Date.parse(summary.completedAt) < cutoff
      );
    },
  });
  ctx.out(JSON.stringify(result, null, 2));
  return 0;
}
