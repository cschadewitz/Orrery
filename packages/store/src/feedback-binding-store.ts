/**
 * Feedback trigger bindings (#449; experimental flag `feedback-triggers`, #1852): the repositories
 * enrolled in this workspace, one binding per repository. Design: docs/feedback-triggers.md.
 *
 * One file holds every binding: `auth/feedback-bindings.json` beside the workspace config, in
 * the owner-only directory that holds the daemon's credentials and remote enrollments, so it is
 * outside every path an agent's run may write. The CLI writes it (`orrery triggers ...`) and the
 * daemon re-reads it, as the credentials file is shared.
 *
 * - **Unique.** At most one binding per `(workspaceId, repositoryId)` and per `bindingId`.
 * - **Revisioned.** A change names the revision it read and the store writes `revision + 1`, or
 *   refuses with `REVISION_STALE`; the check and the write are under the file's lock, so two
 *   writers cannot both apply a change to the same revision.
 * - **Durable.** A write goes to a temporary file that is synced, renamed over the file, and the
 *   directory synced, before the change is acknowledged.
 * - **Fail closed.** A file that does not parse, or holds a binding that does not, refuses every
 *   read and write (`CONFIG_INVALID`) until it is fixed. Nothing is skipped.
 * - **Readers never write.** `list` and `get` read the file as it stands; they create nothing.
 */
import { randomUUID } from "node:crypto";
import { mkdir, open, readFile, rm } from "node:fs/promises";
import { dirname, join } from "node:path";
import { z } from "zod";
import { FeedbackBindingSchema, OrreryError, type FeedbackBinding } from "@orrery/core";
import { replaceFile, syncDirectory } from "./durable-file.js";
import { withFileLock } from "./file-lock.js";

/** The bindings file's name inside the workspace's `auth/` directory. */
export const FEEDBACK_BINDINGS_FILE = "feedback-bindings.json";

const FileSchema = z.strictObject({ version: z.literal(1), bindings: z.array(FeedbackBindingSchema) });

export interface FeedbackBindingStore {
  /** Every binding, in enrollment order. */
  list(): Promise<FeedbackBinding[]>;
  get(bindingId: string): Promise<FeedbackBinding | undefined>;
  /** The binding of `repositoryId` in `workspaceId`, if there is one. */
  forRepository(workspaceId: string, repositoryId: number): Promise<FeedbackBinding | undefined>;
  /** Add a new binding at revision 1. Refused when its id or its repository is already bound. */
  create(binding: FeedbackBinding): Promise<FeedbackBinding>;
  /**
   * Replace the binding at `expectedRevision` with `change(current)`, stored at the next
   * revision. `change` may not alter the binding's identity (id, provider, repository, workspace).
   */
  update(
    bindingId: string,
    expectedRevision: number,
    change: (current: FeedbackBinding) => FeedbackBinding,
  ): Promise<FeedbackBinding>;
  /** Remove the binding at `expectedRevision`. */
  remove(bindingId: string, expectedRevision: number): Promise<void>;
}

/** A new binding id: `fb-` and 16 hex digits, short enough to name a principal after it. */
export function newFeedbackBindingId(): string {
  return `fb-${randomUUID().replace(/-/g, "").slice(0, 16)}`;
}

function invalid(message: string, cause?: unknown): OrreryError {
  return new OrreryError("CONFIG_INVALID", message, undefined, cause === undefined ? undefined : { cause });
}

const notFound = (bindingId: string) => new OrreryError("CONFIG_INVALID", `no feedback binding ${bindingId}`);

/** The rules every write is decided by, on the bindings as they stand under the lock. */
function decide(
  bindings: readonly FeedbackBinding[],
  op:
    | { kind: "create"; binding: FeedbackBinding }
    | {
        kind: "update";
        bindingId: string;
        expectedRevision: number;
        change: (current: FeedbackBinding) => FeedbackBinding;
      }
    | { kind: "remove"; bindingId: string; expectedRevision: number },
): { bindings: FeedbackBinding[]; result?: FeedbackBinding } {
  if (op.kind === "create") {
    const binding = FeedbackBindingSchema.parse(op.binding);
    if (binding.revision !== 1) throw invalid("a new binding starts at revision 1");
    if (bindings.some((b) => b.bindingId === binding.bindingId))
      throw invalid(`feedback binding ${binding.bindingId} already exists`);
    const same = bindings.find((b) => b.workspaceId === binding.workspaceId && b.repositoryId === binding.repositoryId);
    if (same)
      throw invalid(
        `repository ${binding.repositoryId} is already enrolled in this workspace as ${same.bindingId}; one binding per repository`,
      );
    return { bindings: [...bindings, binding], result: binding };
  }
  const index = bindings.findIndex((b) => b.bindingId === op.bindingId);
  const current = bindings[index];
  if (!current) throw notFound(op.bindingId);
  if (current.revision !== op.expectedRevision)
    throw new OrreryError(
      "REVISION_STALE",
      `feedback binding ${op.bindingId} is at revision ${current.revision}, not ${op.expectedRevision}`,
      { bindingId: op.bindingId, revision: current.revision },
    );
  if (op.kind === "remove") return { bindings: bindings.filter((_, i) => i !== index) };
  const next = FeedbackBindingSchema.parse({ ...op.change(structuredClone(current)), revision: current.revision + 1 });
  for (const key of ["bindingId", "provider", "repositoryId", "workspaceId"] as const)
    if (next[key] !== current[key]) throw invalid(`a binding's ${key} cannot change; unenroll and enroll again`);
  const updated = bindings.slice();
  updated[index] = next;
  return { bindings: updated, result: next };
}

/** The file-backed store: see the module comment. */
export class FileFeedbackBindingStore implements FeedbackBindingStore {
  constructor(readonly file: string) {}

  /** The store for the workspace whose config is in `configDir`. */
  static forConfigDir(configDir: string): FileFeedbackBindingStore {
    return new FileFeedbackBindingStore(join(configDir, "auth", FEEDBACK_BINDINGS_FILE));
  }

  private async read(): Promise<FeedbackBinding[]> {
    let text: string;
    try {
      text = await readFile(this.file, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw invalid("the feedback bindings file cannot be read", error);
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch (error) {
      throw invalid("the feedback bindings file is not valid JSON; every binding is refused until it is fixed", error);
    }
    const result = FileSchema.safeParse(parsed);
    if (!result.success)
      throw invalid("the feedback bindings file holds an invalid binding; every binding is refused until it is fixed");
    return result.data.bindings;
  }

  private async write(bindings: readonly FeedbackBinding[]): Promise<void> {
    const dir = dirname(this.file);
    await mkdir(dir, { recursive: true, mode: 0o700 });
    const tmp = `${this.file}.${process.pid}.${randomUUID()}.tmp`;
    try {
      const handle = await open(tmp, "wx", 0o600);
      try {
        await handle.writeFile(`${JSON.stringify({ version: 1, bindings }, null, 2)}\n`);
        await handle.sync();
      } finally {
        await handle.close();
      }
      await replaceFile(tmp, this.file);
    } catch (error) {
      await rm(tmp, { force: true });
      throw new OrreryError("STORE_WRITE", "the feedback bindings file could not be written", undefined, {
        cause: error,
      });
    }
    await syncDirectory(dir);
  }

  private async mutate(op: Parameters<typeof decide>[1]): Promise<FeedbackBinding | undefined> {
    await mkdir(dirname(this.file), { recursive: true, mode: 0o700 });
    return withFileLock(`${this.file}.lock`, async () => {
      const { bindings, result } = decide(await this.read(), op);
      await this.write(bindings);
      return result;
    });
  }

  async list(): Promise<FeedbackBinding[]> {
    return this.read();
  }
  async get(bindingId: string): Promise<FeedbackBinding | undefined> {
    return (await this.read()).find((b) => b.bindingId === bindingId);
  }
  async forRepository(workspaceId: string, repositoryId: number): Promise<FeedbackBinding | undefined> {
    return (await this.read()).find((b) => b.workspaceId === workspaceId && b.repositoryId === repositoryId);
  }
  async create(binding: FeedbackBinding): Promise<FeedbackBinding> {
    return (await this.mutate({ kind: "create", binding }))!;
  }
  async update(
    bindingId: string,
    expectedRevision: number,
    change: (current: FeedbackBinding) => FeedbackBinding,
  ): Promise<FeedbackBinding> {
    return (await this.mutate({ kind: "update", bindingId, expectedRevision, change }))!;
  }
  async remove(bindingId: string, expectedRevision: number): Promise<void> {
    await this.mutate({ kind: "remove", bindingId, expectedRevision });
  }
}

/** The in-process reference store, for tests and embedders. Same rules, copies in and out. */
export class InMemoryFeedbackBindingStore implements FeedbackBindingStore {
  private bindings: FeedbackBinding[] = [];

  async list(): Promise<FeedbackBinding[]> {
    return structuredClone(this.bindings);
  }
  async get(bindingId: string): Promise<FeedbackBinding | undefined> {
    return structuredClone(this.bindings.find((b) => b.bindingId === bindingId));
  }
  async forRepository(workspaceId: string, repositoryId: number): Promise<FeedbackBinding | undefined> {
    return structuredClone(this.bindings.find((b) => b.workspaceId === workspaceId && b.repositoryId === repositoryId));
  }
  async create(binding: FeedbackBinding): Promise<FeedbackBinding> {
    const { bindings, result } = decide(this.bindings, { kind: "create", binding: structuredClone(binding) });
    this.bindings = bindings;
    return structuredClone(result!);
  }
  async update(
    bindingId: string,
    expectedRevision: number,
    change: (current: FeedbackBinding) => FeedbackBinding,
  ): Promise<FeedbackBinding> {
    const { bindings, result } = decide(this.bindings, { kind: "update", bindingId, expectedRevision, change });
    this.bindings = bindings;
    return structuredClone(result!);
  }
  async remove(bindingId: string, expectedRevision: number): Promise<void> {
    this.bindings = decide(this.bindings, { kind: "remove", bindingId, expectedRevision }).bindings;
  }
}
