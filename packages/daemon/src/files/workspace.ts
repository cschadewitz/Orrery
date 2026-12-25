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
 * bytes and their hash be the same. A ref whose copy has gone is looked at again like a new one.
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
import { FILE_MAX_BYTES, isTextMediaType, OPAQUE_MEDIA_TYPE, type WorkspaceFileRef } from "@orrery/protocol";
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
/** How many versions of files are remembered, over all runs. */
const MAX_VERSIONS = 4096;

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
  /** What the host reports of that version; absent where it cannot. */
  identity?: string | undefined;
  /** Relative to the workspace, links followed. */
  path: string;
  bound: boolean;
  redacted?: true;
  /** Hashes it was sent as: other than `raw` where protected values were taken out. */
  sent: Set<string>;
}

/** Not served. `reason` is for the audit log. */
class Refused extends Error {
  constructor(readonly reason: string) {
    super(reason);
  }
}

const NOT_BOUND = "read by path over SFTP: not shown to be the file that was checked";

export function workspaceFiles(source: WorkspaceFileSource): FileResolver<"workspace"> {
  /** By ref, newest version last; the refs in the order they were last used. */
  const versions = new Map<string, Version[]>();
  const lanes = new Map<string, Lane>();

  const remember = (key: string, version: Version): Version => {
    const known = versions.get(key) ?? [];
    const same = known.find((v) => v.raw === version.raw && v.path === version.path);
    // The identity is the latest: the same bytes may have been written again.
    const current = same ? Object.assign(same, { identity: version.identity, bound: version.bound }) : version;
    versions.delete(key);
    versions.set(key, [...known.filter((v) => v !== same), current].slice(-16));
    for (const oldest of versions.keys()) {
      if (versions.size <= MAX_VERSIONS) break;
      versions.delete(oldest);
    }
    return current;
  };

  /** The file as it is now, copied whole unless the last copy is still it. */
  const look = async (
    ref: WorkspaceFileRef,
    folder: Folder,
    key: string,
    { refuse, copies }: WorkspaceFileOptions,
  ): Promise<{ version: Version } | Exclude<ResolvedFile, { file: unknown }>> => {
    const hosts = source.hosts();
    const reads: WorkspaceReads | undefined =
      folder.elsewhere?.reads ?? (hosts.hasHost(folder.hostId) ? hosts.host(folder.hostId).fs.workspace : undefined);
    if (!reads)
      throw new OrreryError("NOT_SUPPORTED", "this daemon does not reach the files of the host this run worked on", {
        hostId: folder.hostId,
      });
    const last = versions.get(key)?.at(-1);
    const lane = lanes.get(folder.hostId) ?? new Lane(COPIES_PER_HOST);
    lanes.set(folder.hostId, lane);
    return lane.run(async () => {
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
              refuse: [...refuse, copies.dir],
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
            return { version: remember(key, { raw, identity, ...where, sent: new Set() }) };
          }
          case "unchanged":
            return { version: remember(key, { ...last!, path: copy.path }) };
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
    const key = JSON.stringify([ref.runId, ref.stepRunId ?? null, folder.hostId, folder.cwd, ref.path]);
    // A piece of a version this ref was given is read from that version's copy, whatever the file is now.
    const wanted = call.contentHash;
    let version = wanted === undefined ? undefined : versions.get(key)?.find((v) => v.sent.has(wanted));
    for (let attempt = 0; ; attempt++) {
      if (!version) {
        const found = await look(ref, folder, key, options);
        if ("omitted" in found) {
          await record({ outcome: "omitted", path: ref.path, reason: found.omitted.reason });
          return found;
        }
        version = found.version;
      }
      const found = await prepared(ref, version, options.copies);
      if (found) {
        const { path, bound } = version;
        if ("omitted" in found) await record({ outcome: "omitted", path, reason: found.omitted.reason });
        else {
          const { contentHash } = found.file;
          version.sent.add(contentHash);
          // A piece of another version is refused (`FilesModel.read`), and the caller is told which there is.
          const reason = folder.elsewhere?.note ?? (bound ? undefined : NOT_BOUND);
          await record(
            wanted === undefined || wanted === contentHash
              ? { outcome: "served", path, contentHash, ...(reason ? { reason } : {}) }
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
    version: Version,
    copies: Snapshots,
  ): Promise<ResolvedFile | undefined> => {
    let current = await whatIsProtected(source, ref.runId);
    for (;;) {
      const { needles, digest } = current;
      const key = `workspace:${sha256(JSON.stringify([ref.runId, ref.stepRunId ?? null, ref.path, version.raw]))}`;
      const body = await source.prepared
        .get(key, digest, async () => {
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
      await delay(REFUSAL_STEP_MS - ((performance.now() - began) % REFUSAL_STEP_MS));
      throw onward ?? workspaceFileNotFound();
    }
  };
}

class CopyGone extends Error {}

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
