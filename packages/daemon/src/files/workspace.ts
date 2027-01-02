/**
 * A file in the folder a run works in, as a file to send (#2539, incubating flag `remote-files`).
 *
 * The caller names any path, so this answers one thing for every path it does not serve: outside the
 * workspace, reached through a link out of it, one of Orrery's own files, not an ordinary file, or
 * not there. The error is the same one, with nothing of the path in it, and it is given only at
 * whole steps of time (`REFUSAL_STEP_MS`), so how long the look took does not tell either. Why it was
 * refused goes to the audit log. Whether the workspace itself is there is looked at first, and says
 * nothing about the path: when it is not, every path is `gone`.
 *
 * Where the file is, and whether it is in the workspace, is decided by the host from the file it
 * opened (`workspace-read.ts` in `@orrery/agents`), never here from a path.
 *
 * **One version.** The file is copied whole into a private folder (`snapshots.ts`), and every piece is
 * read from that copy. Which copies a ref may be sent is kept here, beside the ref: run, step, host,
 * folder and path. So a copy made for one run is not reached through another run's ref, though the
 * bytes and their hash be the same. A ref whose copy has gone is looked at again like a new one, also
 * when what was prepared from that copy is still in memory: no version outlives its copy.
 *
 * **A file that is written again and again** (#2545) is copied for one look at a time, however many
 * ask: those that come meanwhile share the next look. Of the versions that are not the newest any
 * more, the `OLD_VERSIONS` read last are kept, and each goes a short while after nobody read it
 * (`snapshots.ts`), so whoever is in the middle of one gets the rest. A caller that has a version
 * already (`knownHash`) is told when it is still the one, without its copy being read; whether the
 * file was copied for that is the host's to say, by its `known` version.
 *
 * **Protected values.** The whole copy is searched for what the run protects before any of it is
 * sent, as an artifact is (`prepare.ts`), under the values as they are on every call.
 *
 * **Asked again on every piece:** the grant and the run (the guard), whether the run's history may be
 * read at all, and the protected values. Not asked again: whether the workspace still holds the file.
 * A caller reading a version it was given gets the rest of it.
 */
import { isUtf8 } from "node:buffer";
import { setTimeout as delay } from "node:timers/promises";
import { binaryMediaTypeOfPath, isOrreryError, OrreryError, sha256, type Workspace } from "@orrery/core";
import type { AgentRegistry, WorkspaceCopy, WorkspaceReads } from "@orrery/agents";
import {
  FILE_MAX_BYTES,
  isTextMediaType,
  OPAQUE_MEDIA_TYPE,
  type FileOmitted,
  type WorkspaceFileRef,
} from "@orrery/protocol";
import type { Orchestrator } from "@orrery/engine";
import { protectedNeedles, redactExecutionValue, type EventStore, type ExecutionStore } from "@orrery/store";
import { workspaceFileNotFound } from "../auth/errors.js";
import type { DelegatedWorkspaces } from "./delegated.js";
import type { FileCall, FileResolver, ResolvedFile, WorkspaceRead } from "./model.js";
import { mediaTypeOfName, safeFileName } from "./name.js";
import { prepareBytes, tooLarge } from "./prepare.js";
import type { PreparedBodies } from "./prepared-bodies.js";
import type { Snapshots } from "./snapshots.js";

export interface WorkspaceFileOptions {
  /** Orrery's own files and folders, absolute: never served, wherever a workspace has them. */
  refuse: readonly string[];
  /** Files the configuration names because they hold a secret, absolute, as it is now: never served either. */
  named?: (() => readonly string[]) | undefined;
  /** Where whole copies are kept. Refused as well. */
  copies: Snapshots;
  /** Finds the files of a step that another daemon ran (`delegated.ts`, #2543). */
  delegated?: DelegatedWorkspaces;
}

export interface WorkspaceFileSource {
  /** Read on each call, like every other read of the read model. */
  stores(): { events: Pick<EventStore, "read" | "readRange">; execution: Pick<ExecutionStore, "getInputs"> };
  state: Orchestrator["getState"];
  hosts(): Pick<AgentRegistry, "host" | "hasHost">;
  prepared: PreparedBodies;
  /** Absent: this daemon was not told what to refuse, and serves no workspace file. */
  options: WorkspaceFileOptions | undefined;
}

/** A refusal is given when the time since the call is a whole number of these. */
export const REFUSAL_STEP_MS = 250;
/** Copies made from one host at once. Further calls wait. */
const COPIES_PER_HOST = 2;
/** How many files are remembered, over all runs. */
const MAX_FILES = 4096;
/** How many versions of one file are kept besides the newest. */
const OLD_VERSIONS = 4;

/** A folder on a host. */
export interface Folder {
  hostId: string;
  cwd: string;
  /** Whether a person chose it: then it may be a link. One Orrery made is a folder or is gone. */
  chosen: boolean;
  /** Reads it where it is not on one of this daemon's hosts, and what the audit log says of that. */
  elsewhere?: { reads: WorkspaceReads; note: string };
}

/** One version of one ref's file. */
interface Version {
  /** Hash of the file as it was copied. */
  raw: string;
  /** What the host reports of that version. */
  identity: string;
  /** Relative to the workspace, links followed. */
  path: string;
  /** Another daemon took protected values of its run out before it sent it. */
  redacted?: true;
  /**
   * The hash it is sent as, by the digest of what was protected then: other than `raw` where values
   * were taken out.
   */
  sent: Map<string, string>;
  /** When it was last described, or a piece of it read. */
  usedAt: number;
}

type Looked = { version: Version } | { omitted: FileOmitted };

/** Not served. `reason` is for the audit log. */
class Refused extends Error {
  constructor(readonly reason: string) {
    super(reason);
  }
}

export function workspaceFiles(source: WorkspaceFileSource): FileResolver<"workspace"> {
  /** By ref, newest version last; the refs in the order they were last used. */
  const versions = new Map<string, Version[]>();
  const lanes = new Map<string, Lane>();
  const looks = new Turns<Looked>();

  /** `found` is the newest version of the file now. What nobody can ask for any more goes. */
  const remember = (key: string, found: Omit<Version, "usedAt">, copies: Snapshots): Version => {
    const known = versions.get(key) ?? [];
    const same = known.find((v) => v.raw === found.raw && v.path === found.path);
    // The identity is the latest: the same bytes may have been written again.
    const newest: Version = Object.assign(same ?? { ...found, usedAt: 0 }, {
      identity: found.identity,
      usedAt: Date.now(),
    });
    const old = known.filter((v) => v !== same).sort((a, b) => a.usedAt - b.usedAt);
    const gone = old.splice(0, Math.max(0, old.length - OLD_VERSIONS)).map((v) => ({ key, raw: v.raw }));
    versions.delete(key);
    versions.set(key, [...old, newest]);
    for (const [oldest, all] of versions) {
      if (versions.size <= MAX_FILES) break;
      versions.delete(oldest);
      gone.push(...all.map((v) => ({ key: oldest, raw: v.raw })));
    }
    if (known.at(-1) === newest && gone.length === 0) return newest;
    for (const { key, raw } of gone) source.prepared.forget(preparedKey(key, raw));
    // The same bytes may be another file's too, and one copy is kept of them.
    const all = [...versions.values()];
    for (const raw of new Set([...gone, ...old].map((v) => v.raw))) {
      if (all.some((file) => file.at(-1)!.raw === raw)) continue;
      if (all.some((file) => file.some((v) => v.raw === raw))) copies.old(raw);
      else void copies.drop(raw);
    }
    return newest;
  };

  /** The file as it is now, copied whole unless the last copy is still it. */
  const look = async (
    ref: WorkspaceFileRef,
    folder: Folder,
    key: string,
    { refuse, named: secret, copies }: WorkspaceFileOptions,
  ): Promise<Looked> => {
    const hosts = source.hosts();
    const reads: WorkspaceReads | undefined =
      folder.elsewhere?.reads ?? (hosts.hasHost(folder.hostId) ? hosts.host(folder.hostId).fs.workspace : undefined);
    if (!reads)
      throw new OrreryError("NOT_SUPPORTED", "this daemon does not reach the files of the host this run worked on", {
        hostId: folder.hostId,
      });
    const lane = lanes.get(folder.hostId) ?? new Lane(COPIES_PER_HOST);
    lanes.set(folder.hostId, lane);
    return lane.run(async () => {
      const last = versions.get(key)?.at(-1);
      const staged = await copies.stage();
      let kept = false;
      try {
        let copy: WorkspaceCopy;
        for (let attempt = 0; ; attempt++) {
          copy = await reads.copy(
            {
              root: folder.cwd,
              rootMayBeLink: folder.chosen,
              path: ref.path,
              refuse: [...refuse, ...(secret?.() ?? []), copies.dir],
              maxBytes: FILE_MAX_BYTES,
              known: last && copies.has(last.raw) ? last.identity : undefined,
            },
            (piece) => staged.write(piece),
          );
          if (copy.outcome !== "changed" || attempt === 1) break;
          await staged.restart();
        }
        switch (copy.outcome) {
          case "copied": {
            kept = true;
            const raw = await staged.keep();
            const { outcome: _copied, size: _size, version: identity, ...where } = copy;
            return { version: remember(key, { raw, identity, ...where, sent: new Map() }, copies) };
          }
          case "unchanged":
            return { version: remember(key, { ...last!, path: copy.path, sent: new Map(last!.sent) }, copies) };
          case "changed":
            throw new OrreryError("FILE_CHANGED", "the file is being written; describe it again when it is done");
          case "gone":
            return { omitted: { reason: "gone", detail: "the workspace of this run is not there any more" } };
          case "withheld":
            return { omitted: { reason: copy.reason, detail: copy.detail } };
          case "tooLarge":
            return tooLarge(`${copy.size} bytes`);
          case "unsupported":
            throw new OrreryError("NOT_SUPPORTED", copy.detail, { hostId: folder.hostId });
          case "refused":
            throw new Refused(copy.reason);
        }
      } finally {
        if (!kept) await staged.discard();
      }
    });
  };

  const resolve = async (
    ref: WorkspaceFileRef,
    call: FileCall,
    record: (read: Omit<WorkspaceRead, "runId" | "stepRunId">) => Promise<void>,
  ): Promise<ResolvedFile> => {
    const { options } = source;
    if (!options) throw new Refused("not-configured");
    const folder = await folderOf(source, ref);
    const noted = folder.elsewhere ? { reason: folder.elsewhere.note } : {};
    const key = JSON.stringify([ref.runId, ref.stepRunId ?? null, folder.hostId, folder.cwd, ref.path]);
    // A piece of a version this ref was given is read from that version's copy, whatever the file is now.
    const { contentHash: wanted, knownHash } = call;
    let version =
      wanted === undefined ? undefined : versions.get(key)?.find((v) => [...v.sent.values()].includes(wanted));
    for (let attempt = 0; ; attempt++) {
      if (!version) {
        const found = await looks.run(key, () => look(ref, folder, key, options));
        if ("omitted" in found) {
          await record({ outcome: "omitted", path: ref.path, reason: found.omitted.reason });
          return found;
        }
        version = found.version;
      }
      version.usedAt = Date.now();
      const { path } = version;
      // Told before its copy is read: how it is sent under what is protected now is known.
      if (
        knownHash !== undefined &&
        version.sent.get((await whatIsProtected(source, ref.runId)).digest) === knownHash
      ) {
        // Kept for the next time, so that the host need not give the file again to tell the same.
        await options.copies.use(version.raw);
        await record({ outcome: "served", path, contentHash: knownHash, ...noted });
        return { unchanged: knownHash };
      }
      const found = await prepared(ref, key, version, options.copies);
      if (found) {
        if ("omitted" in found) await record({ outcome: "omitted", path, reason: found.omitted.reason });
        else {
          const { contentHash } = found.file;
          // A piece of another version is refused (`FilesModel.read`), and the caller is told which there is.
          await record(
            wanted === undefined || wanted === contentHash
              ? { outcome: "served", path, contentHash, ...noted }
              : { outcome: "failed", path, contentHash, reason: "FILE_CHANGED" },
          );
        }
        return found;
      }
      // The copy went between two steps. It is made again, once: a second time something removes them.
      if (attempt === 1) throw new OrreryError("INTERNAL", "a copy of this file could not be kept");
      version = undefined;
    }
  };

  /** What is sent of a version under what is protected now; undefined when its copy is gone. */
  const prepared = async (
    ref: WorkspaceFileRef,
    key: string,
    version: Version,
    copies: Snapshots,
  ): Promise<Exclude<ResolvedFile, { unchanged: string }> | undefined> => {
    let current = await whatIsProtected(source, ref.runId);
    for (;;) {
      const { needles, digest } = current;
      // Also for a body that is held ready, which is sent only as long as its copy is kept.
      if (!(await copies.use(version.raw))) {
        source.prepared.forget(preparedKey(key, version.raw));
        return undefined;
      }
      const body = await source.prepared
        .get(preparedKey(key, version.raw), digest, async () => {
          const bytes = await copies.read(version.raw);
          if (!bytes) throw new CopyGone();
          return prepareBytes(bytes, declaredType(ref.path, bytes), needles);
        })
        .catch((error: unknown) => {
          if (error instanceof CopyGone) return undefined;
          throw error;
        });
      // A value may have been added while the body was prepared.
      current = await whatIsProtected(source, ref.runId);
      if (current.digest !== digest) continue;
      if (!body || "omitted" in body) return body;
      const { bytes, contentHash, mediaType, redacted } = body;
      version.sent.set(digest, contentHash);
      return {
        file: {
          name: safeFileName({ name: ref.path, mediaType }, (text) => redactExecutionValue(text, needles)),
          mediaType,
          size: bytes.length,
          contentHash,
          ...(redacted || version.redacted ? { redacted: true } : {}),
          read: (offset, length) => bytes.subarray(offset, offset + length),
        },
      };
    }
  };

  return async (ref, call) => {
    const { recordWorkspaceRead } = call;
    // Every read of a workspace is recorded, so one that cannot be is not made.
    if (!recordWorkspaceRead) throw workspaceFileNotFound();
    const { runId, stepRunId } = ref;
    const record = async (read: Omit<WorkspaceRead, "runId" | "stepRunId">) => {
      const { needles } = await whatIsProtected(source, runId);
      recordWorkspaceRead({ ...read, runId, stepRunId, path: redactExecutionValue(read.path, needles) });
    };
    const began = performance.now();
    try {
      return await resolve(ref, call, record);
    } catch (error) {
      if (!(error instanceof Refused)) {
        const failure = told(error);
        await record({ outcome: "failed", path: ref.path, reason: failure.code });
        throw failure;
      }
      await record({ outcome: "refused", path: ref.path, reason: error.reason });
      const onward = RUN_ID.test(runId) ? await source.options?.delegated?.onward(runId, source.state) : undefined;
      await until(began + REFUSAL_STEP_MS * (Math.floor((performance.now() - began) / REFUSAL_STEP_MS) + 1));
      throw onward ?? workspaceFileNotFound();
    }
  };
}

class CopyGone extends Error {}

/** What a version of a file is held under once it is ready to send. `file` is its key among the versions. */
const preparedKey = (file: string, raw: string): string => `workspace:${sha256(JSON.stringify([file, raw]))}`;

/** Not before `time`: a timer may come a millisecond or two early, and then it is waited on. */
async function until(time: number): Promise<void> {
  for (let left = time - performance.now(); left > 0; left = time - performance.now()) await delay(Math.ceil(left));
}

/** An error a caller may be told. One of the file system's own names paths of the host. */
function told(error: unknown): OrreryError {
  if (isOrreryError(error)) return error;
  return new OrreryError("INTERNAL", "the workspace could not be read", undefined, { cause: error });
}

export async function whatIsProtected(
  source: Pick<WorkspaceFileSource, "stores">,
  runId: string,
): Promise<{ needles: string[]; digest: string }> {
  const inputs = RUN_ID.test(runId) ? await source.stores().execution.getInputs(runId) : undefined;
  const needles = protectedNeedles(inputs?.secrets ?? []).filter((needle) => needle !== "");
  return { needles, digest: sha256(JSON.stringify([...needles].sort())) };
}

/** A run id comes from a client and becomes a file name in the store. */
export const RUN_ID = /^[A-Za-z0-9_-]{1,128}$/;

/**
 * The folder a ref is about: the run's workspace, or the one the step's agent worked in, which a step
 * that forked a session or ran in a checkout of its own has apart (#1140, #1852). A step that ran no
 * agent of its own, or in the run's session, worked in the run's workspace.
 */
async function folderOf(source: WorkspaceFileSource, { runId, stepRunId }: WorkspaceFileRef): Promise<Folder> {
  if (!RUN_ID.test(runId)) throw new Refused("no-such-run");
  const state = await source.state(runId).catch((error: unknown) => {
    if (isOrreryError(error) && error.code === "RUN_NOT_FOUND") throw new Refused("no-such-run");
    throw error;
  });
  // The check before any read of what a run left (`requireArtifactReadable`): the state may be a kept one.
  await source.stores().events.readRange(runId, { limit: 1 });
  const own = folderOfRun(state.run.workspace);
  if (stepRunId === undefined) return own;
  if (!Object.hasOwn(state.steps, stepRunId)) throw new Refused("no-such-step");
  const delegated = source.options?.delegated?.folder(state, stepRunId);
  if (delegated) return delegated;
  const opened = (await source.stores().events.read(runId)).findLast(
    (event) => event.type === "agent.session.opened" && event.payload.stepRunId === stepRunId,
  );
  if (opened?.type !== "agent.session.opened") return own;
  return folderOfStep(own, opened.payload);
}

export function folderOfRun({ hostId, cwd, repo, provider }: Workspace): Folder {
  // A run of the worktree provider without a work item works in the repository itself.
  return { hostId, cwd, chosen: provider !== "git-worktree" || cwd === repo };
}

/** Where a step's agent worked, from what its session was opened with. */
export function folderOfStep(run: Folder, { hostId, cwd }: { hostId: string; cwd: string }): Folder {
  return { hostId, cwd, chosen: cwd === run.cwd ? run.chosen : false };
}

/** What a file is said to be: by its name, and by whether its bytes are text. Nobody recorded a type. */
function declaredType(path: string, bytes: Buffer): string {
  const named = binaryMediaTypeOfPath(path);
  if (named !== undefined) return named;
  if (!isUtf8(bytes) || bytes.includes(0)) return OPAQUE_MEDIA_TYPE;
  const text = mediaTypeOfName(path);
  return text !== undefined && isTextMediaType(text) ? text : "text/plain";
}

/**
 * One piece of work at a time for each key. A call that comes while one is under way does not take
 * its answer, which may be older than the call: it shares the next one with all that come meanwhile.
 */
class Turns<T> {
  private readonly running = new Map<string, { over: Promise<void>; next?: Promise<T> }>();

  run(key: string, work: () => Promise<T>): Promise<T> {
    const now = this.running.get(key);
    return now ? (now.next ??= now.over.then(() => this.start(key, work))) : this.start(key, work);
  }

  private start(key: string, work: () => Promise<T>): Promise<T> {
    const result = work();
    const over = result.then(
      () => undefined,
      () => undefined,
    );
    const turn: { over: Promise<void>; next?: Promise<T> } = { over };
    this.running.set(key, turn);
    void over.then(() => {
      if (!turn.next) this.running.delete(key);
    });
    return result;
  }
}

/** Runs at most `width` at a time; the rest wait their turn. */
export class Lane {
  private running = 0;
  private readonly waiting: (() => void)[] = [];
  constructor(private readonly width: number) {}

  async run<T>(work: () => Promise<T>): Promise<T> {
    if (this.running >= this.width) await new Promise<void>((resolve) => this.waiting.push(resolve));
    else this.running++;
    try {
      return await work();
    } finally {
      // The place goes to the next one waiting, or is free.
      const next = this.waiting.shift();
      if (next) next();
      else this.running--;
    }
  }
}
