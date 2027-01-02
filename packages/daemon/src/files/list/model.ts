/**
 * `files.list` (#2544, incubating flag `remote-files`): which files a run or one of its steps has.
 *
 * First what the run's log recorded, newest first: what steps delivered, each in its latest version,
 * and what agents returned. Then the files in the folders the run worked in, by path (`folder.ts`),
 * for a caller who may read them. A file that a step delivered, also as an earlier version, is not
 * listed once more from its folder.
 *
 * **Which folder.** The run's own, and any that a step's agent had to itself. Only the run's own can
 * have a recorded commit to compare with. Asked about a step, the list has what that step delivered,
 * returned and wrote, and of what git calls changed in a folder it shared, all but the files another
 * step's tool wrote: such an entry has no `stepRunId`, because nothing says which step did it.
 *
 * **A step that another daemon ran** has what it delivered and returned here. The paths its tools named
 * are in that daemon's workspace, and may be the same as paths of this one, so they are left out. Who ran
 * a step is on record with the delegation. The log need not show it: such a step may have named no file.
 *
 * **Pages.** The order does not depend on when a page is asked for, and the cursor says after which
 * file to go on, so a file that does not change is on exactly one page. What the log recorded after
 * the first page is left for the next listing.
 *
 * The caller is the guard's (`auth/guard.ts`), before any of this runs.
 */
import { posix } from "node:path";
import { binaryMediaTypeOfPath, isOrreryError } from "@orrery/core";
import { posixWorkspacePath } from "@orrery/agents";
import {
  FILES_LIST_DEFAULT_LIMIT,
  OPAQUE_MEDIA_TYPE,
  type FileEntry,
  type FilesListParams,
  type FilesListResult,
} from "@orrery/protocol";
import { redactExecutionValue, type EventStore } from "@orrery/store";
import { runNotFound } from "../../auth/errors.js";
import { mediaTypeOfName, safeFileName } from "../name.js";
import type { FoundFile } from "../run-files.js";
import {
  folderOfRun,
  folderOfStep,
  Lane,
  RUN_ID,
  whatIsProtected,
  type Folder,
  type WorkspaceFileSource,
} from "../workspace.js";
import { Cursors, type Place } from "./cursor.js";
import { pageOfFolder, type FolderFiles, type FolderPage } from "./folder.js";
import { incomplete, type Gap } from "./gaps.js";
import { RunLogs, type RunLog } from "./run-log.js";

export interface FileListSource extends Pick<WorkspaceFileSource, "state" | "hosts" | "options"> {
  stores(): { events: Pick<EventStore, "readRange" | "lastSeq"> } & ReturnType<WorkspaceFileSource["stores"]>;
}

export interface FileList {
  /** `folders`: whether this caller may read files of the folders the run worked in. */
  list(params: FilesListParams, caller: { folders: boolean }): Promise<FilesListResult>;
}

/** Listings that look at one host at once. Further ones wait. */
const LOOKS_PER_HOST = 2;

/** A folder of a run, by the step it belongs to: "" for the run's own, which comes first. */
interface Named extends FolderFiles {
  key: string;
  gaps: Gap[];
}

export function fileList(source: FileListSource): FileList {
  const cursors = new Cursors();
  const logs = new RunLogs(() => source.stores().events);
  const lanes = new Map<string, Lane>();

  const pageOf = async (files: Named, ask: Omit<Parameters<typeof pageOfFolder>[2], "refuse">): Promise<FolderPage> => {
    const { hostId } = files.folder;
    const hosts = source.hosts();
    const reads = hosts.hasHost(hostId) ? hosts.host(hostId).fs.workspace : undefined;
    const { options } = source;
    if (!reads || !options) return { files: [], gaps: ["unsupported"] };
    const lane = lanes.get(hostId) ?? new Lane(LOOKS_PER_HOST);
    lanes.set(hostId, lane);
    try {
      return await lane.run(() =>
        pageOfFolder(reads, files, {
          ...ask,
          refuse: [...options.refuse, ...(options.named?.() ?? []), options.copies.dir],
        }),
      );
    } catch (error) {
      // What the log recorded, and what the other folders hold, is listed all the same.
      if (!isOrreryError(error)) return { files: [], gaps: ["unreadable"] };
      if (error.code === "AGENT_TRANSPORT") return { files: [], gaps: ["host"] };
      throw error;
    }
  };

  return {
    async list({ runId, stepRunId, cursor, limit = FILES_LIST_DEFAULT_LIMIT }, caller) {
      if (!RUN_ID.test(runId)) throw runNotFound(runId);
      const state = await source.state(runId);
      const { run, steps } = state;
      // The check before any read of what a run left: the state may be a kept one.
      await source.stores().events.readRange(runId, { limit: 1 });
      const withheld = caller.folders ? {} : { withheld: true as const };
      if (stepRunId !== undefined && !Object.hasOwn(steps, stepRunId)) return { entries: [], ...withheld };
      const log = await logs.read(runId);
      const place: Place = cursor
        ? cursors.open(runId, stepRunId, cursor)
        : { upTo: log.through, after: { event: Number.MAX_SAFE_INTEGER, n: 0 }, gaps: [] };
      const { needles } = await whatIsProtected(source, runId);
      const redact = (text: string): string => redactExecutionValue(text, needles);
      const isProtected = (name: string): boolean => redact(name) !== name;

      const own = folderOfRun(run.workspace);
      const folderOf = (step: string): Folder => {
        const opened = log.folders.get(step);
        return opened ? folderOfStep(own, opened) : own;
      };
      const known = log.recorded.filter((f) => f.seq <= place.upTo);
      const isAsked = (step: string): boolean => stepRunId === undefined || step === stepRunId;
      const asked = known.filter(({ file }) => isAsked(file.stepRunId));
      const recorded = latest(asked);
      const entries: FileEntry[] = [];
      const gaps = new Set(place.gaps);
      if (log.full) gaps.add("many");
      let { after } = place;
      const answer = (more: boolean): FilesListResult => {
        const missing = incomplete(gaps);
        return {
          entries,
          ...(more ? { nextCursor: cursors.seal(runId, stepRunId, { ...place, after, gaps: [...gaps] }) } : {}),
          ...(missing === undefined ? {} : { incomplete: missing }),
          ...withheld,
        };
      };

      if ("event" in after) {
        const { event, n } = after;
        const rest = recorded.filter((f) => f.seq < event || (f.seq === event && f.n > n));
        for (const file of rest.slice(0, limit)) {
          const { stepRunId: by } = file.file;
          const inFolder = relativeTo(folderOf(by), file.path)?.replace(attemptFolder(runId, by), "");
          entries.push(recordedEntry(file, inFolder, redact, isProtected));
          after = { event: file.seq, n: file.n };
        }
        if (rest.length > limit) return answer(true);
        if (!caller.folders) return answer(false);
        after = { folder: "", path: "" };
        if (entries.length === limit) return answer(true);
      }
      if (!caller.folders) return answer(false);

      const delegated = source.options?.delegated;
      const isElsewhere = (step: string): boolean => {
        try {
          return delegated?.has(state, step) === true;
        } catch {
          // A record that cannot be read is still one of a step that was handed over.
          return true;
        }
      };
      const elsewhere = new Set(Object.keys(steps).filter(isElsewhere));
      if (stepRunId === undefined ? elsewhere.size > 0 : elsewhere.has(stepRunId)) gaps.add("elsewhere");
      if (stepRunId !== undefined && elsewhere.has(stepRunId)) return answer(false);

      const { folder: from, path: last } = after;
      const base = run.workspace.rootProvisioning?.baseCommit;
      const others = known.filter(({ file }) => !isAsked(file.stepRunId));
      const folders = foldersOf({ log, elsewhere, own, folderOf, recorded: asked, others, stepRunId, base });
      for (const files of folders.filter(({ key }) => key >= from)) {
        for (const gap of files.gaps) gaps.add(gap);
        const page = await pageOf(files, {
          after: files.key === from ? last : "",
          count: limit - entries.length,
          isProtected,
        });
        for (const gap of page.gaps) gaps.add(gap);
        for (const { entry, stepRunId: by } of page.files) {
          const { path, size, changedAt } = entry;
          const mediaType = binaryMediaTypeOfPath(path) ?? mediaTypeOfName(path) ?? OPAQUE_MEDIA_TYPE;
          entries.push({
            ref: { kind: "workspace", runId, ...(files.key ? { stepRunId: files.key } : {}), path },
            name: safeFileName({ name: path, mediaType }, redact),
            ...folderName(path),
            mediaType,
            size,
            ...(by === undefined ? { source: "changed" } : { stepRunId: by, source: "written" }),
            ...timeOf(changedAt),
          });
        }
        after = { folder: files.key, path: page.next ?? "" };
        if (page.next !== undefined) return answer(true);
        // The next page starts with the next folder, if there is one.
        const next = folders[folders.indexOf(files) + 1];
        if (!next) break;
        after = { folder: next.key, path: "" };
        if (entries.length === limit) return answer(true);
      }
      return answer(false);
    },
  };
}

type Numbered = FoundFile & { n: number };

/** Newest first, and of an artifact with several versions the last. `n` is the place within its event. */
function latest(files: readonly FoundFile[]): Numbered[] {
  const names = new Set<string>();
  const places = new Map<number, number>();
  const numbered = files.map((file) => {
    const n = places.get(file.seq) ?? 0;
    places.set(file.seq, n + 1);
    return { ...file, n };
  });
  return numbered
    .sort((a, b) => b.seq - a.seq || a.n - b.n)
    .filter(({ file, name }) => {
      if (file.ref.kind !== "artifact") return true;
      if (names.has(name)) return false;
      names.add(name);
      return true;
    });
}

function recordedEntry(
  { file, name, path, at }: FoundFile,
  inFolder: string | undefined,
  redact: (text: string) => string,
  isProtected: (name: string) => boolean,
): FileEntry {
  const { ref, stepRunId, mediaType, size } = file;
  return {
    ref,
    name: safeFileName({ name, path, mediaType }, redact),
    ...(inFolder !== undefined && !isProtected(inFolder) ? folderName(inFolder) : {}),
    mediaType,
    size,
    stepRunId,
    source: ref.kind === "artifact" ? "artifact" : "media",
    at,
  };
}

/**
 * What the engine puts before the name of a file a step hands in (`planDeliverables`), so that another
 * attempt's file is never taken for it. The workflow named the folder this is in.
 */
const attemptFolder = (runId: string, stepRunId: string): string => `.orrery-attempts/${runId}/${stepRunId}/`;

/** The folder a path is in, without what would change how it reads; nothing at the top. */
function folderName(path: string): { dir?: string } {
  const dir = posix.dirname(path).replace(/[\p{Cc}\p{Cs}\p{Zl}\p{Zp}\p{Bidi_Control}]/gu, "");
  return dir === "." || dir === "" ? {} : { dir };
}

/** A file system or a host may give a time that no date has. */
function timeOf(changedAt: number): { at?: string } {
  const time = new Date(changedAt);
  return Number.isNaN(time.getTime()) ? {} : { at: time.toISOString() };
}

/** A path on the host relative to a folder, `/` between names; undefined when it is not said to be in it. */
function relativeTo(folder: Folder, path: string | undefined): string | undefined {
  if (path === undefined) return undefined;
  const name = posixWorkspacePath([folder.cwd], path);
  return name === "." ? undefined : name;
}

/** The folders to list, the run's own first and then by step, with the names the log has for each. */
function foldersOf(run: {
  log: RunLog;
  /** The steps that another daemon ran. */
  elsewhere: ReadonlySet<string>;
  own: Folder;
  folderOf: (step: string) => Folder;
  /** What the steps asked about recorded, and what the other ones did. */
  recorded: readonly FoundFile[];
  others: readonly FoundFile[];
  stepRunId: string | undefined;
  base: string | undefined;
}): Named[] {
  const { log, elsewhere, own, folderOf, recorded, others, stepRunId, base } = run;
  const isOwn = (folder: Folder): boolean => folder.hostId === own.hostId && folder.cwd === own.cwd;
  const keyOf = (folder: Folder): string => JSON.stringify([folder.hostId, folder.cwd]);
  /** The first step of each folder that is not the run's own. */
  const owners = new Map<string, string>();
  for (const step of [...log.folders.keys()].sort()) {
    if (elsewhere.has(step)) continue;
    const folder = folderOf(step);
    if (!isOwn(folder) && !owners.has(keyOf(folder))) owners.set(keyOf(folder), step);
  }
  const written = new Map<string, Map<string, string>>();
  const byOthers = new Map<string, Set<string>>();
  const delivered = new Map<string, Set<string>>();
  const put = <T>(into: Map<string, T>, key: string, empty: () => T): T => {
    const there = into.get(key) ?? empty();
    into.set(key, there);
    return there;
  };
  /** The folder of the step's a path is in, or the run's, and its name there. */
  const placed = (step: string, path: string): { key: string; name: string } | undefined => {
    const folder = folderOf(step);
    const inStep = relativeTo(folder, path);
    const key = isOwn(folder) ? "" : owners.get(keyOf(folder));
    // A folder that only a step of another daemon has is not listed, and its names are no other folder's.
    if (inStep !== undefined) return key === undefined ? undefined : { key, name: inStep };
    // Named by a path through a link, or elsewhere: the host tells which.
    return { key: "", name: relativeTo(own, path) ?? path };
  };
  for (const { stepRunId: step, path } of [...log.written.values()].sort((a, b) => a.seq - b.seq)) {
    if (elsewhere.has(step)) continue;
    const at = placed(step, path);
    if (!at) continue;
    const { key, name } = at;
    if (stepRunId === undefined || step === stepRunId) put(written, key, () => new Map()).set(name, step);
    else put(byOthers, key, () => new Set()).add(name);
  }
  const deliver = (files: readonly FoundFile[], into: Map<string, Set<string>>): void => {
    for (const { file, path } of files) {
      if (path === undefined) continue;
      const at = placed(file.stepRunId, path);
      if (at) put(into, at.key, () => new Set()).add(at.name);
    }
  };
  deliver(recorded, delivered);
  deliver(others, byOthers);

  const files = (key: string, folder: Folder, hasBase: boolean, gaps: Gap[]): Named => {
    const mine = written.get(key) ?? new Map<string, string>();
    const notMine = [...(byOthers.get(key) ?? [])].filter((name) => !mine.has(name));
    const without = new Set([...(delivered.get(key) ?? []), ...notMine]);
    return { key, folder, written: mine, without, gaps, ...(hasBase ? { base } : {}) };
  };
  const ownGaps: Gap[] = base === undefined ? ["no-start"] : [];
  if (stepRunId === undefined)
    return [
      files("", own, base !== undefined, ownGaps),
      ...[...owners.values()].sort().map((step) => files(step, folderOf(step), false, ["own-folder"])),
    ];
  const folder = folderOf(stepRunId);
  if (isOwn(folder)) return [files("", own, base !== undefined, ownGaps)];
  // In the run's folder, only what this step's own tools wrote there.
  return [files("", own, false, []), files(owners.get(keyOf(folder))!, folder, false, ["own-folder"])];
}
