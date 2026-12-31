/**
 * Workflow drafts (#180): the daemon half of the visual workflow editor (#181, #182).
 *
 * **A draft is a file beside the workflow, never the workflow.** Opening the editor copies
 * the workflow's YAML into `<workflow dir>/.drafts/<id>@<owner>.json`, with the base it was
 * taken from, the layout, and an undo history; every edit lands there. The live file changes
 * only on an explicit, reviewed publish. `.drafts/` and `.layout/` are dot directories, which
 * the configured `workflows/**` globs never descend into, so neither is ever loaded as a
 * workflow.
 *
 * **Every edit goes through the comment-preserving YAML document.** Operations are semantic
 * (add a node, connect two, rename one) and each is applied to the `yaml` package's
 * `Document` with `setIn`, `deleteIn` and the collection APIs - the same representation
 * `config-model.ts` and template assignment edit - so comments, key order, quoting and blank
 * lines survive, and a published change diffs exactly like the hand edit it stands for.
 *
 * **Layout is separate metadata.** A dragged node's position is a `place` operation on the
 * draft's layout record, never a field in the workflow: a drag cannot show in a workflow diff,
 * and a node nobody pinned is drawn by the client's automatic layout. Publishing writes the
 * layout to `<workflow dir>/.layout/<id>.json`.
 *
 * **One draft per workflow, owned by whoever opened it.** Another principal sees it read-only
 * rather than starting a competing one (docs/design/70-workflow-editing.md). Every mutation
 * names the revision it was made against, under a per-workflow lock, so two windows cannot
 * overwrite each other; publish names the review it confirmed and runs under the
 * configuration writer lock, re-checking the base file, then activates a generation exactly
 * as `templates.publish` does. A refused activation restores the previous file.
 */
import { readdir, lstat, mkdir, readFile, realpath, rmdir, unlink } from "node:fs/promises";
import { isDeepStrictEqual } from "node:util";
import { basename, dirname, isAbsolute, join, posix, relative, resolve, sep } from "node:path";
import {
  isAlias,
  isMap,
  isNode,
  isScalar,
  isSeq,
  parseDocument,
  stringify,
  type Document,
  type Node,
  type Pair,
  type YAMLMap,
  type YAMLSeq,
} from "yaml";
import { z } from "zod";
import {
  expandPatterns,
  OrreryError,
  parseOrreryConfig,
  parsePromptTemplate,
  parseWorkflow,
  type WorkflowDefinition,
  sha256,
  systemClock,
  validateWorkflow,
  WorkflowDefinitionSchema,
  AgentNodeSchema,
  DecisionNodeSchema,
  EndNodeSchema,
  GateNodeSchema,
  LoopNodeSchema,
  NodeDefSchema,
  ParallelNodeSchema,
  SetNodeSchema,
  StartNodeSchema,
  SubworkflowNodeSchema,
  type Clock,
  type ValidationContext,
  type WorkflowGraph,
  type NodeDef,
} from "@orrery/core";
import {
  draftGraphKey,
  DraftLayoutSchema,
  ProtocolFault,
  WORKFLOW_CREATE_SOURCES,
  type ConfigApplyResult,
  type ConfigGetResult,
  type DraftGraphPath,
  type DraftGraphStep,
  type DraftIssue,
  type DraftLayout,
  type DraftOperation,
  type WorkflowDraftGetResult,
  type WorkflowDraftPublishResult,
  type NewWorkflowDraftSummary,
  type WorkflowCreateTarget,
  type WorkflowDraftCreateParams,
  type WorkflowDraftListNewResult,
  type WorkflowDraftReview,
  type WorkflowDraftWrites,
  type WorkflowDraftView,
  type WorkflowDeleteParams,
  type WorkflowDeleteResult,
  type WorkflowRenameParams,
  type WorkflowRenameResult,
} from "@orrery/protocol";
import { withFileLock } from "@orrery/store";
import { atomicSource } from "./template-authoring.js";

/** The same bound template authoring puts on one source. */
const MAX_TEXT = 262_144;
/** Undo steps kept per draft, and the most bytes of history the draft file carries. */
const MAX_HISTORY = 100;
const MAX_HISTORY_BYTES = 4 * 1024 * 1024;
/**
 * The most UTF-8 bytes one serialized draft file may hold: what the draft readers accept. A
 * write over it is refused, so no draft is ever saved that cannot be opened again.
 */
const MAX_DRAFT_BYTES = MAX_HISTORY_BYTES * 2;
const DRAFTS_DIR = ".drafts";
const LAYOUT_DIR = ".layout";
/**
 * Drafts of workflows that do not exist yet (#1373) live in one place under the configuration
 * directory, `.drafts/new/`, so they are found by id without a workflow file to sit beside.
 */
const NEW_DIR = "new";
/** A never-published draft's base: no file, no text, a version publish counts up from to 1. */
const NEW_BASE_VERSION = "0";
const NEW_BASE_REVISION = sha256("");
/** The folder a new workflow goes in when no configured pattern takes one. */
const DEFAULT_NEW_FOLDER = "workflows";
const GLOB_CHARS = /[*?[{]/;

export interface WorkflowDraftOptions {
  baseDir: string;
  readConfig(): Promise<ConfigGetResult>;
  /** The configuration writer lock publication holds, shared with `config.set` and templates. */
  exclusive<T>(command: () => Promise<T>): Promise<T>;
  applyLocked(
    params: { expectedRevision: string; expectedGeneration: string; validateOnly: boolean },
    recheck: () => Promise<void>,
  ): Promise<ConfigApplyResult>;
  /** The active generation's references; absent before a generation exists. */
  validationContext(): ValidationContext | undefined;
  /**
   * The `custom:*` node types the active generation has an executor for (#1376), for the
   * editor's palette. Absent, or undefined before a generation exists: the view leaves them out.
   */
  customNodeTypes?(): readonly string[] | undefined;
  clock?: Clock;
}

/** Which draft a record is: its workflow, its owner and when it was made. */
export interface DraftInstance {
  workflowId: string;
  owner: string;
  createdAt: string;
  /**
   * For a publish alone (#1892): the token of the review publish made inside the lock, from the
   * draft, the workflow file and the templates as they are then: what a covered publish binds to.
   */
  reviewToken?: string;
  /** For a publish alone (#1892): every other file it is about to write, exactly as it writes it. */
  writes?: WorkflowDraftWrites;
}

/** Who is asking, and the two authority checks the guard hands every configuration method. */
export interface DraftCaller {
  principalId: string;
  read(): Promise<void>;
  write(): Promise<void>;
  /**
   * Set only for a coordinator call covered by a draft's approval (#1891): asked synchronously at
   * the effect boundary, inside the draft's lock and after the last await before the write (or,
   * for a call that writes nothing, with the very record its answer is made from), with the
   * caller's draft as it is then, or undefined when there is none. It throws to refuse, and then
   * nothing is written. Create and open never make a draft under it: with no draft there is
   * nothing it covers. A coordinator's approved publish (#1892) carries one too, asked before the
   * first filesystem change (a folder included) with the review publish made in the lock
   * (`reviewToken`) and the files it is about to write (`writes`).
   */
  instance?: (draft: DraftInstance | undefined) => void;
}

/** Whether anything is at `path`; a missing parent is nothing there. Only reads. */
async function present(path: string): Promise<boolean> {
  return lstat(path).then(
    () => true,
    (error: unknown) => {
      const code = (error as { code?: string }).code;
      if (code === "ENOENT" || code === "ENOTDIR") return false;
      throw error;
    },
  );
}

function instanceOf(record: DraftRecord): DraftInstance {
  return { workflowId: record.workflowId, owner: record.owner, createdAt: record.createdAt };
}

function refuse(message: string): never {
  throw new ProtocolFault("CONFIG_STALE", message);
}
function invalid(message: string): never {
  throw new OrreryError("CONFIG_INVALID", message);
}

const SnapshotSchema = z.object({ text: z.string(), layout: DraftLayoutSchema });
const DraftRecordSchema = z.object({
  v: z.literal(1),
  workflowId: z.string(),
  owner: z.string(),
  createdAt: z.string(),
  updatedAt: z.string(),
  revision: z.number().int().nonnegative(),
  base: z.object({ version: z.string(), revision: z.string(), text: z.string(), layout: DraftLayoutSchema }),
  text: z.string(),
  layout: DraftLayoutSchema,
  past: z.array(SnapshotSchema),
  future: z.array(SnapshotSchema),
  /** A workflow that does not exist yet (#1373): where publish creates it, relative to the configuration directory. */
  created: z.object({ path: z.string() }).optional(),
  /**
   * A starter's prompt templates (#1377), relative paths. `text` is absent on one that was
   * already in the workspace when the draft was made: it is kept, never written.
   */
  templates: z.array(z.object({ id: z.string(), path: z.string(), text: z.string().optional() })).optional(),
});
type DraftRecord = z.infer<typeof DraftRecordSchema>;
type Snapshot = z.infer<typeof SnapshotSchema>;
const LayoutFileSchema = z.object({ v: z.literal(1), workflowId: z.string(), graphs: DraftLayoutSchema.shape.graphs });

interface WorkflowSource {
  path: string;
  text: string;
  /** sha256 of `text`; for a new workflow, the empty base's, or `exists` once a file is at its path. */
  revision: string;
  version: string;
  /** A workflow that does not exist yet (#1373). */
  created?: {
    path: string;
    covered: boolean;
    pattern?: string;
    /** A starter's templates (#1377), with whether each is kept and covered as of now. */
    templates?: { id: string; path: string; kept: boolean; covered: boolean }[];
    templatePattern?: string;
  };
}

/** A registered workflow file, as the registry would load it. */
interface ScannedWorkflow {
  path: string;
  text: string;
  id: string;
  version: string;
  name: string;
}

const emptyLayout = (): DraftLayout => ({ graphs: {} });

/**
 * The next version a publish writes. Trailing digits count up (`1` → `2`, `1.4` → `1.5`,
 * `v3` → `v4`); a version with none gains `.1`. Publication needs a new version - a recorded
 * version with different content is refused by generation activation (#179).
 */
export function nextWorkflowVersion(version: string): string {
  const match = /^(.*?)(\d+)$/.exec(version);
  return match ? `${match[1]}${Number(match[2]) + 1}` : `${version}.1`;
}

export class WorkflowDraftService {
  private readonly clock: Clock;
  constructor(private readonly options: WorkflowDraftOptions) {
    this.clock = options.clock ?? systemClock;
  }

  /* ---------- reads ---------- */

  async get(workflowId: string, caller: DraftCaller): Promise<WorkflowDraftGetResult> {
    await caller.read();
    const located = await this.locate(workflowId);
    if (!located.source) {
      await caller.read();
      return { draft: null, layout: emptyLayout(), editable: false, reason: located.reason };
    }
    const linked = await this.linkedFolder(located.source);
    // A new workflow's draft lives elsewhere, so it is still shown; its publish refuses the link.
    if (linked !== undefined && !located.source.created) {
      await caller.read();
      return { draft: null, layout: emptyLayout(), editable: false, reason: linked };
    }
    const layout = linked === undefined ? await this.publishedLayout(located.source.path, workflowId) : emptyLayout();
    const record = await this.findDraft(located.source, workflowId);
    const draft = record ? this.view(record, located.source, caller.principalId) : null;
    await caller.read();
    return {
      draft,
      layout,
      editable: located.reason === undefined,
      ...(located.reason !== undefined ? { reason: located.reason } : {}),
    };
  }

  /* ---------- writes ---------- */

  /** The caller's draft, created from the live file if there is none; somebody else's, read-only. */
  async open(workflowId: string, caller: DraftCaller): Promise<WorkflowDraftView> {
    await caller.write();
    const source = await this.editable(workflowId);
    return this.locked(source, workflowId, async () => {
      const existing = await this.findDraft(source, workflowId);
      // A covered open answers only with the draft its approval covers, and never makes one.
      caller.instance?.(existing && instanceOf(existing));
      if (existing) return this.view(existing, source, caller.principalId);
      // A new workflow's draft is made by create; with it gone there is nothing to open.
      if (source.created) refuse("This draft no longer exists. Create the workflow again.");
      const now = this.clock.isoNow();
      const layout = await this.publishedLayout(source.path, workflowId);
      const record: DraftRecord = {
        v: 1,
        workflowId,
        owner: caller.principalId,
        createdAt: now,
        updatedAt: now,
        revision: 0,
        base: { version: source.version, revision: source.revision, text: source.text, layout },
        text: source.text,
        layout,
        past: [],
        future: [],
      };
      await caller.write();
      await this.writeDraft(source, record, true);
      return this.view(record, source, caller.principalId);
    });
  }

  async apply(
    params: { workflowId: string; expectedRevision: number; ops: DraftOperation[] },
    caller: DraftCaller,
  ): Promise<WorkflowDraftView> {
    return this.mutate(params, caller, (record) => {
      const next = applyOperations(record.text, record.layout, params.ops, params.workflowId);
      if (next.text === record.text && isDeepStrictEqual(next.layout, record.layout)) return undefined;
      return {
        current: next,
        past: trimHistory([...record.past, { text: record.text, layout: record.layout }]),
        future: [],
      };
    });
  }

  async undo(params: { workflowId: string; expectedRevision: number }, caller: DraftCaller) {
    return this.mutate(params, caller, (record) => {
      const previous = record.past.at(-1);
      if (!previous) invalid("There is nothing to undo.");
      return {
        current: previous,
        past: record.past.slice(0, -1),
        future: trimHistory([...record.future, { text: record.text, layout: record.layout }]),
      };
    });
  }

  async redo(params: { workflowId: string; expectedRevision: number }, caller: DraftCaller) {
    return this.mutate(params, caller, (record) => {
      const following = record.future.at(-1);
      if (!following) invalid("There is nothing to redo.");
      return {
        current: following,
        past: trimHistory([...record.past, { text: record.text, layout: record.layout }]),
        future: record.future.slice(0, -1),
      };
    });
  }

  /**
   * The exact definition this revision of the caller's own draft describes, for a dry run (#183).
   * Refused while validation finds an error, as publish is; nothing is written.
   *
   * `admit` makes the run from it under the draft's lock (#1891 review): it reads the caller's draft
   * again there and refuses, before `create` is called, unless it is still at this revision with
   * these exact bytes. Then `create` is handed `bind`, which asks a covered call's check with the
   * draft as it is now; `create` asks it after its last await before the run is made. Every draft
   * writer takes the same lock, so nothing can replace or edit the draft until the run exists.
   * Nothing `create` does may take a draft lock.
   */
  async dryRunSource(
    params: { workflowId: string; expectedRevision: number },
    caller: DraftCaller,
  ): Promise<{
    definition: WorkflowDefinition;
    revision: number;
    instance: DraftInstance;
    admit: <T>(create: (bind: () => void) => Promise<T>) => Promise<T>;
  }> {
    await caller.write();
    const source = await this.editable(params.workflowId);
    const record = await this.locked(source, params.workflowId, async () => {
      const own = await this.ownDraft(source, params, caller);
      caller.instance?.(instanceOf(own));
      return own;
    });
    const errors = this.issues(record.text, record.workflowId, pendingTemplates(record)).filter(
      (issue) => issue.severity === "error",
    ).length;
    if (errors) invalid(`${plural(errors, "validation error")} to fix before a dry run.`);
    const definition = parseWorkflow(record.text, `${params.workflowId} (draft revision ${record.revision})`);
    if (definition.id !== params.workflowId) invalid("The draft's id is not the workflow's.");
    const admit = <T>(create: (bind: () => void) => Promise<T>): Promise<T> =>
      this.locked(source, params.workflowId, async () => {
        const live = await this.ownDraft(source, params, caller);
        const bind = () => caller.instance?.(instanceOf(live));
        // A covered call hears first whether this is still the approved draft at all.
        bind();
        if (live.createdAt !== record.createdAt || live.text !== record.text)
          refuse("The draft changed after the dry run read it. Reload it and run it again.");
        return create(bind);
      });
    return { definition, revision: record.revision, instance: instanceOf(record), admit };
  }

  /** The exact bytes publish would write, and the token that binds a publish to them. */
  async review(
    params: { workflowId: string; expectedRevision: number },
    caller: DraftCaller,
  ): Promise<WorkflowDraftReview> {
    await caller.write();
    const source = await this.editable(params.workflowId);
    const record = await this.ownDraft(source, params, caller);
    const plan = await this.templatePlan(record, source);
    const review = this.prepareReview(record, source, plan, (await this.publishWrites(record, source)).writes);
    await caller.write();
    // Writes nothing: bound to the very record the review was made from.
    caller.instance?.(instanceOf(record));
    return review;
  }

  async publish(
    params: { workflowId: string; expectedRevision: number; reviewToken: string },
    caller: DraftCaller,
  ): Promise<WorkflowDraftPublishResult> {
    return this.options.exclusive(async () => {
      await caller.write();
      const source = await this.editable(params.workflowId);
      // Everything up to the effect boundary below only reads: a publish refused there, or before
      // it, leaves the configuration directory as it found it, folders included (#1892). The draft
      // lock alone is taken, inside the drafts folder the draft lives in, and never makes that folder.
      return this.locked(
        source,
        params.workflowId,
        async () => {
          const record = await this.ownDraft(source, params, caller);
          const plan = await this.templatePlan(record, source);
          const planned = await this.publishWrites(record, source);
          const review = this.prepareReview(record, source, plan, planned.writes);
          if (review.reviewToken !== params.reviewToken)
            refuse(
              "The draft, the workflow or the templates it brings changed after review. Review the new diff before publishing.",
            );
          const errors = this.issues(review.text, params.workflowId, pendingTemplates(record)).filter(
            (issue) => issue.severity === "error",
          );
          if (errors.length) invalid(`Fix ${plural(errors.length, "validation error")} before publishing.`);
          const config = await this.options.readConfig();
          if (!config.generation) throw new OrreryError("NOT_SUPPORTED", "Publishing needs configuration generations.");
          const created = source.created;
          if (created && !created.covered) invalid(uncovered(created.path, created.pattern));
          if (created && uncoveredTemplate(created)) invalid(uncoveredTemplate(created)!);
          // Every path publish writes was verified inside the configuration directory, reached
          // without a symlink, by `publishWrites`, which only reads. A new workflow's folder may not
          // exist yet: it is made after the effect boundary, and verified again once it is.
          const { toWrite, templatePaths, layoutPath, previousLayout, layoutText } = planned;
          if (!created || (await present(dirname(source.path)))) await this.writable(source.path);
          await caller.write();

          // The effect boundary (#1892): nothing is awaited between this check and the first change
          // to the filesystem, a folder included. A coordinator's publish is refused here unless this
          // is still the draft and the review the person approved, it would write exactly the files
          // they were shown, and they may still make it; then nothing is written, and nothing made.
          caller.instance?.({ ...instanceOf(record), reviewToken: review.reviewToken, writes: planned.writes });
          /* What this attempt has written, so a failure at any later step undoes exactly that,
           and only while the bytes on disk are still the ones it wrote: a file somebody else
           has replaced since is theirs. The draft is kept until activation succeeds, so a
           failed publish can be retried from it. */
          let wroteFile = false;
          let wroteLayout = false;
          const wroteTemplates: { path: string; text: string }[] = [];
          /* The folders this attempt made, removed again on failure while they are still empty. */
          const madeDirs: string[] = [];
          const makeDir = async (dir: string) => {
            const first = await mkdir(dir, { recursive: true });
            if (first === undefined) return;
            for (let at = resolve(dir); ; at = dirname(at)) {
              madeDirs.push(at);
              if (at === resolve(first) || dirname(at) === at) break;
            }
          };
          const owned = async (path: string, text: string) =>
            (await readBounded(path).catch(missingAsUndefined)) === text;
          /* Undo one write. A step that cannot be undone is not swallowed: the refusal says which
           file is left behind, so nobody mistakes a half-published workflow for a clean one. */
          const left: string[] = [];
          const undo = async (path: string, text: string, previous: string | undefined) => {
            try {
              if (!(await owned(path, text))) return;
              if (previous === undefined) await unlink(path);
              else await atomicSource(path, previous, false);
            } catch (error) {
              left.push(`${this.shown(path)} (${error instanceof Error ? error.message : String(error)})`);
            }
          };
          const restore = async (cause: unknown): Promise<never> => {
            for (const template of wroteTemplates) await undo(template.path, template.text, undefined);
            if (wroteFile) await undo(source.path, review.text, created ? undefined : source.text);
            if (wroteLayout) await undo(layoutPath, layoutText, previousLayout);
            // Deepest first; a folder somebody else has put a file in since is theirs, and stays.
            for (const dir of [...madeDirs].sort((a, b) => b.length - a.length)) await rmdir(dir).catch(() => {});
            if (left.length)
              throw new OrreryError(
                "CONFIG_INVALID",
                `Publishing failed (${cause instanceof Error ? cause.message : String(cause)}) and could not undo its own writes: ${left.join("; ")}. Put ${left.length === 1 ? "that file" : "those files"} right by hand before publishing again.`,
              );
            throw cause;
          };
          let apply: ConfigApplyResult;
          try {
            if (created) {
              await makeDir(dirname(source.path));
              await this.writable(source.path);
            }
            // A new workflow is an exclusive create: a file that appeared at its path is never replaced.
            await atomicSource(source.path, review.text, created !== undefined).catch((error: unknown) => {
              if (created && (error as { code?: string }).code === "EEXIST") invalid(fileExists(created.path));
              throw error;
            });
            wroteFile = true;
            for (const [index, template] of toWrite.entries()) {
              const path = templatePaths[index]!;
              await makeDir(dirname(path));
              await this.writable(path);
              // Exclusive: one that appeared since review is somebody's. It is never overwritten,
              // and publish stops for a new review rather than keep it on a plan nobody saw.
              await atomicSource(path, template.text, true).catch((error: unknown) => {
                if ((error as { code?: string }).code === "EEXIST")
                  refuse(
                    `The template '${template.id}' appeared at ${template.path} after review. Review the workflow again.`,
                  );
                throw error;
              });
              wroteTemplates.push({ path, text: template.text });
            }
            await makeDir(dirname(layoutPath));
            await atomicSource(layoutPath, layoutText, previousLayout === undefined);
            wroteLayout = true;
            apply = await this.options.applyLocked(
              {
                expectedRevision: config.config.revision,
                expectedGeneration: config.generation.activeGeneration,
                validateOnly: false,
              },
              async () => {
                await caller.write();
                const now = await readBounded(source.path);
                if (sha256(now) !== sha256(review.text)) refuse("The workflow file changed during publication.");
              },
            );
          } catch (error) {
            return restore(error);
          }
          if (apply.outcome === "invalid") {
            const first = apply.validation.errors[0];
            return restore(
              new OrreryError(
                "CONFIG_INVALID",
                first
                  ? `Activation refused the published workflow: ${first.path}: ${first.message}`
                  : "Activation refused the published workflow.",
              ),
            );
          }
          await unlink(this.draftPath(source, params.workflowId, record.owner)).catch(() => {});
          return { workflowId: params.workflowId, version: review.nextVersion, apply };
        },
        { make: false },
      );
    });
  }

  async discard(params: { workflowId: string; expectedRevision: number }, caller: DraftCaller) {
    await caller.write();
    const source = await this.editable(params.workflowId);
    return this.locked(source, params.workflowId, async () => {
      const record = await this.ownDraft(source, params, caller);
      await caller.write();
      caller.instance?.(instanceOf(record));
      await unlink(this.draftPath(source, params.workflowId, record.owner));
      return { discarded: true as const };
    });
  }

  /* ---------- delete (#1378) ---------- */

  /**
   * Delete a published workflow's file and its layout sidecar, then activate a generation
   * without it (#1378). `validateOnly` is the review. Refused, with the uses named, while the
   * program settings or a step in another workflow refer to it, while a configured workflow
   * cannot be parsed to check, while any unpublished draft of it exists, or while another file
   * registers the same id: a delete never leaves a reference dangling and never rewrites one.
   * Past runs keep reading the definition their store recorded when they started (#330).
   */
  async deleteWorkflow(params: WorkflowDeleteParams, caller: DraftCaller): Promise<WorkflowDeleteResult> {
    return this.options.exclusive(async () => {
      await caller.write();
      const source = await this.editable(params.workflowId);
      if (source.created)
        invalid(`The workflow '${params.workflowId}' was never published. Discard its draft instead.`);
      return this.locked(source, params.workflowId, async () => {
        const { review } = await this.deleteReview(source, params.workflowId);
        if (params.validateOnly) {
          await caller.read();
          return review;
        }
        if (review.sourceRevision !== params.expectedSourceRevision)
          refuse("The workflow changed since it was reviewed. Review the delete again.");
        deletable(params.workflowId, review);
        const config = await this.options.readConfig();
        if (!config.generation)
          throw new OrreryError("NOT_SUPPORTED", "Deleting a workflow needs configuration generations.");
        const layoutPath = this.layoutPath(source.path, params.workflowId);
        await this.contained(source.path, "The workflow");
        await this.contained(layoutPath, "The workflow's layout file");
        await this.writable(source.path);
        const reviewed = await lstat(source.path, { bigint: true });
        if (!reviewed.isFile() || reviewed.isSymbolicLink()) invalid("The workflow is no longer a regular file.");
        const layoutText = await readBounded(layoutPath).catch(missingAsUndefined);
        await caller.write();
        // The final guard: the same bytes, the same file, and still nothing that refers to it.
        const { review: current, text: checked } = await this.deleteReview(source, params.workflowId);
        if (current.sourceRevision !== params.expectedSourceRevision)
          refuse("The workflow changed since it was reviewed. Review the delete again.");
        deletable(params.workflowId, current);
        const now = await lstat(source.path, { bigint: true });
        if (!now.isFile() || now.isSymbolicLink() || now.dev !== reviewed.dev || now.ino !== reviewed.ino)
          refuse("The workflow file was replaced since it was reviewed. Review the delete again.");
        await unlink(source.path);
        let removedLayout = false;
        /* Put back what this delete removed - the bytes the final check read - unless something
           has since been written there. */
        const restore = async (cause: unknown): Promise<never> => {
          const left: string[] = [];
          for (const [path, text] of [
            [source.path, checked],
            ...(removedLayout && layoutText !== undefined ? [[layoutPath, layoutText] as const] : []),
          ] as const) {
            try {
              await atomicSource(path, text, true);
            } catch (error) {
              if ((error as { code?: string }).code !== "EEXIST")
                left.push(`${this.shown(path)} (${error instanceof Error ? error.message : String(error)})`);
            }
          }
          if (left.length)
            throw new OrreryError(
              "CONFIG_INVALID",
              `Deleting failed (${cause instanceof Error ? cause.message : String(cause)}) and could not put back ${left.join("; ")}. Restore ${left.length === 1 ? "that file" : "those files"} by hand.`,
            );
          throw cause;
        };
        let apply: ConfigApplyResult;
        try {
          if (layoutText !== undefined) {
            await unlink(layoutPath);
            removedLayout = true;
          }
          apply = await this.options.applyLocked(
            {
              expectedRevision: config.config.revision,
              expectedGeneration: config.generation.activeGeneration,
              validateOnly: false,
            },
            async () => {
              await caller.write();
              if (await this.present(this.shown(source.path)))
                refuse("A workflow file appeared at the deleted path during activation.");
            },
          );
        } catch (error) {
          return restore(error);
        }
        if (apply.outcome === "invalid") {
          const first = apply.validation.errors[0];
          return restore(
            new OrreryError(
              "CONFIG_INVALID",
              first
                ? `Activation refused the configuration without this workflow: ${first.path}: ${first.message}`
                : "Activation refused the configuration without this workflow.",
            ),
          );
        }
        return { ...review, deleted: true, apply };
      });
    });
  }

  /**
   * Rename a published workflow's id (#1378), rewriting every reference to it in the same
   * reviewed change: the program settings in the configuration file, and each step in another
   * workflow that runs it by name, which is published at its next version. The file moves to
   * `<newId>.yaml` beside it when it was named for its id, with its layout. `validateOnly` is the
   * review; the rename names its `reviewToken`, which binds every file read or written. Refused
   * while a reference cannot be checked or rewritten, while any draft of it exists, or while the
   * new id or path is taken. Every file is put back if activation refuses the result.
   */
  async renameWorkflow(params: WorkflowRenameParams, caller: DraftCaller): Promise<WorkflowRenameResult> {
    return this.options.exclusive(async () => {
      await caller.write();
      const { workflowId, newId } = params;
      if (newId === workflowId) invalid("The new id is the same as the old one.");
      const source = await this.editable(workflowId);
      if (source.created) invalid(`The workflow '${workflowId}' was never published. Rename its draft instead.`);
      return this.locked(source, workflowId, async () => {
        const plan = await this.renamePlan(source, workflowId, newId);
        if (params.validateOnly) {
          await caller.read();
          return plan.review;
        }
        if (plan.review.reviewToken !== params.reviewToken)
          refuse("The workflow, a file it updates or the configuration changed since review. Review the rename again.");
        renamable(workflowId, plan.review);
        const config = await this.options.readConfig();
        if (!config.generation)
          throw new OrreryError("NOT_SUPPORTED", "Renaming a workflow needs configuration generations.");
        const newPath = resolve(this.options.baseDir, ...plan.review.newPath.split("/"));
        const oldLayout = this.layoutPath(source.path, workflowId);
        const newLayout = this.layoutPath(newPath, newId);
        for (const [path, what] of [
          [source.path, "The workflow"],
          [newPath, "The renamed workflow"],
          [oldLayout, "The workflow's layout file"],
          [newLayout, "The renamed workflow's layout file"],
          ...plan.files.map((file) => [file.path, "A workflow that refers to it"] as const),
          ...(plan.config ? [[plan.config.path, "The configuration file"] as const] : []),
        ] as const)
          await this.contained(path, what);
        for (const file of plan.files) await this.writable(file.path);
        await this.writable(source.path);
        await caller.write();
        // The final guard: the same token over the same bytes, still nothing unchecked or drafted.
        const current = await this.renamePlan(source, workflowId, newId);
        if (current.review.reviewToken !== params.reviewToken)
          refuse("The workflow, a file it updates or the configuration changed since review. Review the rename again.");
        renamable(workflowId, current.review);

        // The layout as the token bound it: generated from and restored to this one snapshot.
        const layoutText = current.layout;
        const moved = newPath !== source.path;
        /* Every write, with what was there before (undefined: nothing), undone newest first and
           only while the bytes on disk are still the ones this rename wrote. */
        const written: { path: string; text: string; previous: string | undefined }[] = [];
        const removed: { path: string; text: string }[] = [];
        const write = async (path: string, text: string, previous: string | undefined) => {
          await atomicSource(path, text, previous === undefined);
          written.push({ path, text, previous });
        };
        const restore = async (cause: unknown): Promise<never> => {
          const left: string[] = [];
          for (const item of removed.reverse()) {
            try {
              await atomicSource(item.path, item.text, true);
            } catch (error) {
              if ((error as { code?: string }).code !== "EEXIST")
                left.push(`${this.shown(item.path)} (${error instanceof Error ? error.message : String(error)})`);
            }
          }
          for (const item of written.reverse()) {
            try {
              if ((await readBounded(item.path).catch(missingAsUndefined)) !== item.text) continue;
              if (item.previous === undefined) await unlink(item.path);
              else await atomicSource(item.path, item.previous, false);
            } catch (error) {
              left.push(`${this.shown(item.path)} (${error instanceof Error ? error.message : String(error)})`);
            }
          }
          if (left.length)
            throw new OrreryError(
              "CONFIG_INVALID",
              `Renaming failed (${cause instanceof Error ? cause.message : String(cause)}) and could not put back ${left.join("; ")}. Restore ${left.length === 1 ? "that file" : "those files"} by hand.`,
            );
          throw cause;
        };
        let apply: ConfigApplyResult;
        try {
          for (const file of current.files) await write(file.path, file.next, file.text);
          if (current.config) await write(current.config.path, current.config.next, current.config.text);
          if (moved) {
            await write(newPath, current.next, undefined).catch((error: unknown) => {
              if ((error as { code?: string }).code === "EEXIST") invalid(fileExists(plan.review.newPath));
              throw error;
            });
            await unlink(source.path);
            removed.push({ path: source.path, text: current.text });
          } else await write(source.path, current.next, current.text);
          if (layoutText !== undefined) {
            const parsed = LayoutFileSchema.safeParse(safeJson(layoutText));
            const relaid = layoutFileText(newId, parsed.success ? { graphs: parsed.data.graphs } : emptyLayout());
            await mkdir(dirname(newLayout), { recursive: true });
            await write(newLayout, relaid, undefined);
            await unlink(oldLayout);
            removed.push({ path: oldLayout, text: layoutText });
          }
          const saved = await this.options.readConfig();
          apply = await this.options.applyLocked(
            {
              expectedRevision: saved.config.revision,
              expectedGeneration: config.generation.activeGeneration,
              validateOnly: false,
            },
            async () => {
              await caller.write();
              for (const item of written)
                if ((await readBounded(item.path).catch(missingAsUndefined)) !== item.text)
                  refuse(`${this.shown(item.path)} changed during activation.`);
            },
          );
        } catch (error) {
          return restore(error);
        }
        if (apply.outcome === "invalid") {
          const first = apply.validation.errors[0];
          return restore(
            new OrreryError(
              "CONFIG_INVALID",
              first
                ? `Activation refused the renamed workflow: ${first.path}: ${first.message}`
                : "Activation refused the renamed workflow.",
            ),
          );
        }
        return { ...current.review, renamed: true, apply };
      });
    });
  }

  /** The rename's review and every file it would write, with the bytes each was read as. */
  private async renamePlan(
    source: WorkflowSource,
    workflowId: string,
    newId: string,
  ): Promise<{
    review: WorkflowRenameResult;
    text: string;
    next: string;
    files: { path: string; text: string; next: string }[];
    config?: { path: string; text: string; next: string };
    layout: string | undefined;
  }> {
    const view = await this.options.readConfig();
    const config = parseOrreryConfig(view.config.parsed);
    const text = await readBounded(source.path);
    const unchecked: string[] = [];
    const updates: string[] = [];
    const files: { path: string; text: string; next: string }[] = [];
    const paths = await expandPatterns(config.workflows, this.options.baseDir);
    if (paths.length > 500) invalid("Too many workflow files to search.");
    const name = basename(source.path);
    const ext = name.endsWith(".yml") ? ".yml" : ".yaml";
    // Moved to `<newId>.yaml` only when it was named for its id and a configured pattern still
    // registers the new path; an exact entry or a narrow glob keeps the file where it is.
    const moveTo = join(dirname(source.path), `${newId}${ext}`);
    const newPath =
      name === `${workflowId}${ext}` && coveredBy(config.workflows, this.shown(moveTo), this.options.baseDir)
        ? moveTo
        : source.path;
    const reads: [string, string][] = [];
    for (const path of paths) {
      if (resolve(path) === resolve(source.path)) continue;
      let otherText: string, other: WorkflowDefinition;
      try {
        otherText = await readBounded(path);
        other = parseWorkflow(otherText, path);
      } catch {
        unchecked.push(this.shown(path));
        continue;
      }
      if (other.id === workflowId)
        invalid(
          `Another file also registers the workflow '${workflowId}' (${this.shown(path)}). Remove the duplicate by hand first.`,
        );
      if (other.id === newId) invalid(`A workflow with the id '${newId}' already exists. Choose another id.`);
      const refs = workflowRefs(other, workflowId);
      for (const node of refs.dynamic) unchecked.push(`workflow:${other.id}:${node}`);
      if (!refs.uses.length) continue;
      for (const node of refs.uses) updates.push(`workflow:${other.id}:${node}`);
      reads.push([path, otherText]);
    }
    if (newPath !== source.path && (await this.present(this.shown(newPath)))) invalid(fileExists(this.shown(newPath)));
    let configPlan: { path: string; text: string; next: string } | undefined;
    const settings = (["workflow", "itemWorkflow"] as const).filter((key) => config.program[key] === workflowId);
    if (settings.length) {
      const path = view.config.path;
      const configText = await readBounded(path);
      const document = parseDocument(configText);
      if (document.errors.length) invalid("The configuration file does not parse.");
      for (const key of settings) {
        // A default the file does not write is still a reference: write the new id explicitly.
        document.setIn(["program", key], newId);
        updates.unshift(`setting:program.${key}`);
      }
      configPlan = { path, text: configText, next: document.toString() };
    }
    const dir = this.draftsDir(source);
    const names = await readdir(dir).catch((error: unknown) => {
      if ((error as { code?: string }).code === "ENOENT") return [] as string[];
      throw error;
    });
    const drafts = names.filter((entry) => entry.startsWith(`${workflowId}@`) && entry.endsWith(".json")).length;
    // Rewrites are only worked out once nothing is unchecked; the refusal names what is.
    if (!unchecked.length)
      for (const [path, otherText] of reads)
        files.push({ path, text: otherText, next: rewriteRefs(otherText, workflowId, newId, this.shown(path)) });
    const document = parseDocument(text);
    if (document.errors.length) invalid("The workflow does not parse.");
    document.set("id", newId);
    const next = document.toString();
    const layout = await readBounded(this.layoutPath(source.path, workflowId)).catch(missingAsUndefined);
    const newLayout = this.layoutPath(newPath, newId);
    if (layout !== undefined && (await this.present(this.shown(newLayout))))
      invalid(`A layout file is already at ${this.shown(newLayout)}. Remove it by hand first.`);
    const reviewToken = sha256(
      JSON.stringify([
        workflowId,
        newId,
        this.shown(source.path),
        sha256(text),
        view.config.revision,
        reads.map(([path, otherText]) => [this.shown(path), sha256(otherText)]),
        unchecked,
        drafts,
        layout === undefined ? null : sha256(layout),
      ]),
    );
    return {
      review: {
        renamed: false,
        path: this.shown(source.path),
        newPath: this.shown(newPath),
        updates,
        unchecked,
        drafts,
        reviewToken,
      },
      text,
      next,
      files,
      ...(configPlan ? { config: configPlan } : {}),
      layout,
    };
  }

  /** What refers to a published workflow, and the revision of the file read for it. */
  private async deleteReview(
    source: WorkflowSource,
    workflowId: string,
  ): Promise<{ review: WorkflowDeleteResult; text: string }> {
    const view = await this.options.readConfig();
    const config = parseOrreryConfig(view.config.parsed);
    const text = await readBounded(source.path);
    const usedBy: string[] = [];
    if (config.program.workflow === workflowId) usedBy.push("setting:program.workflow");
    if (config.program.itemWorkflow === workflowId) usedBy.push("setting:program.itemWorkflow");
    const unchecked: string[] = [];
    const paths = await expandPatterns(config.workflows, this.options.baseDir);
    if (paths.length > 500) invalid("Too many workflow files to search.");
    for (const path of paths) {
      if (resolve(path) === resolve(source.path)) continue;
      let other: WorkflowDefinition;
      try {
        other = parseWorkflow(await readBounded(path), path);
      } catch {
        unchecked.push(this.shown(path));
        continue;
      }
      if (other.id === workflowId) {
        usedBy.push(`file:${this.shown(path)}`);
        continue;
      }
      const refs = workflowRefs(other, workflowId);
      for (const node of refs.uses) usedBy.push(`workflow:${other.id}:${node}`);
      // A workflow chosen at run time may be this one: unchecked, not unused.
      for (const node of refs.dynamic) unchecked.push(`workflow:${other.id}:${node}`);
    }
    const dir = this.draftsDir(source);
    const names = await readdir(dir).catch((error: unknown) => {
      if ((error as { code?: string }).code === "ENOENT") return [] as string[];
      throw error;
    });
    const drafts = names.filter((name) => name.startsWith(`${workflowId}@`) && name.endsWith(".json")).length;
    return {
      review: {
        deleted: false,
        path: this.shown(source.path),
        sourceRevision: sha256(text),
        usedBy,
        unchecked,
        drafts,
      },
      text,
    };
  }

  /* ---------- new workflows (#1373) ---------- */

  /**
   * A draft of a workflow that does not exist yet: blank (start, one agent step, end), or a copy
   * of a registered workflow, a starter or a one-off run's graph (`recorded` reads it, #2446)
   * under the new id and name. Its base is empty, so it is dirty from
   * the start; publish creates the file with an exclusive create. Refused when the id is taken
   * by a registered workflow, by another never-published draft, or by a file at the target.
   */
  async create(
    params: WorkflowDraftCreateParams,
    caller: DraftCaller,
    recorded?: () => Promise<WorkflowDefinition>,
  ): Promise<WorkflowDraftView> {
    await caller.write();
    const { workflowId } = params;
    const view = await this.options.readConfig();
    const config = parseOrreryConfig(view.config.parsed);
    const target = createTarget(config.workflows, this.options.baseDir);
    if ("reason" in target) invalid(target.reason);
    const registered = await this.scan(config.workflows);
    if (registered.some((file) => file.id === workflowId))
      invalid(`A workflow with the id '${workflowId}' already exists. Choose another id.`);
    const from = params.from ?? { kind: "blank" as const };
    let text: string, layout: DraftLayout;
    let templates: DraftRecord["templates"];
    if (from.kind === "starter") {
      text = copyWorkflow(from.text, workflowId, params.name);
      layout = emptyLayout();
      templates = await this.starterTemplates(from.templates, config.templates);
    } else if (from.kind === "workflow") {
      const copied = await this.locate(from.workflowId);
      if (!copied.source || copied.source.created) invalid(`There is no workflow '${from.workflowId}' to copy.`);
      text = copyWorkflow(copied.source.text, workflowId, params.name);
      layout = await this.publishedLayout(copied.source.path, from.workflowId);
    } else if (from.kind === "run") {
      if (!recorded) invalid("There is no recorded run to copy here.");
      text = workflowText(await recorded(), workflowId, params.name);
      layout = emptyLayout();
    } else {
      text = blankWorkflow(workflowId, params.name, config.agents[0]?.id);
      layout = emptyLayout();
    }
    if (text.length > MAX_TEXT) invalid("The workflow would exceed the editing bound.");
    const source = await this.newSource(
      posix.join(target.folder, `${workflowId}.yaml`),
      config.workflows,
      templates,
      config.templates,
    );
    if (source.revision !== NEW_BASE_REVISION) invalid(fileExists(source.created!.path));
    return this.locked(source, workflowId, async () => {
      const existing = await this.findDraft(source, workflowId);
      // A covered create never makes a draft: with one there it is refused below, as for anyone.
      caller.instance?.(existing && instanceOf(existing));
      if (existing)
        invalid(
          existing.owner === caller.principalId
            ? `You already have a new workflow '${workflowId}' in draft. Open it, or choose another id.`
            : `Someone else is already drafting a new workflow '${workflowId}'. Choose another id.`,
        );
      const now = this.clock.isoNow();
      const record: DraftRecord = {
        v: 1,
        workflowId,
        owner: caller.principalId,
        createdAt: now,
        updatedAt: now,
        revision: 0,
        base: { version: NEW_BASE_VERSION, revision: NEW_BASE_REVISION, text: "", layout: emptyLayout() },
        text,
        layout,
        past: [],
        future: [],
        created: { path: source.created!.path },
        ...(templates ? { templates } : {}),
      };
      await caller.write();
      await this.writeDraft(source, record, true);
      return this.view(record, source, caller.principalId);
    });
  }

  /** Where a new workflow goes, and every never-published draft, for the Workflows list. */
  async listNew(caller: DraftCaller): Promise<WorkflowDraftListNewResult> {
    await caller.read();
    const view = await this.options.readConfig();
    const config = parseOrreryConfig(view.config.parsed);
    const target = createTarget(config.workflows, this.options.baseDir);
    const dir = await this.verifiedDrafts(this.newHome());
    const names = await readdir(dir).catch((error: unknown) => {
      if ((error as { code?: string }).code === "ENOENT") return [] as string[];
      throw error;
    });
    const drafts: NewWorkflowDraftSummary[] = [];
    for (const name of names.filter((entry) => entry.endsWith(".json")).sort()) {
      const parsed = DraftRecordSchema.safeParse(
        safeJson(await readBounded(join(dir, name), MAX_DRAFT_BYTES).catch(() => "")),
      );
      if (!parsed.success || !parsed.data.created) continue;
      const record = parsed.data;
      const document = toDocument(record.text);
      const title =
        document && typeof document === "object" && typeof (document as { name?: unknown }).name === "string"
          ? (document as { name: string }).name
          : record.workflowId;
      drafts.push({
        workflowId: record.workflowId,
        name: title,
        path: record.created!.path,
        covered: coveredBy(config.workflows, record.created!.path, this.options.baseDir),
        owner: { principalId: record.owner, you: record.owner === caller.principalId },
        updatedAt: record.updatedAt,
      });
    }
    await caller.read();
    return {
      ...("reason" in target ? { reason: target.reason } : { target }),
      drafts,
      sources: [...WORKFLOW_CREATE_SOURCES],
    };
  }

  /* ---------- the draft record ---------- */

  private async mutate(
    params: { workflowId: string; expectedRevision: number },
    caller: DraftCaller,
    change: (record: DraftRecord) => { current: Snapshot; past: Snapshot[]; future: Snapshot[] } | undefined,
  ): Promise<WorkflowDraftView> {
    await caller.write();
    const source = await this.editable(params.workflowId);
    return this.locked(source, params.workflowId, async () => {
      const record = await this.ownDraft(source, params, caller);
      const next = change(record);
      if (!next) {
        caller.instance?.(instanceOf(record));
        return this.view(record, source, caller.principalId);
      }
      const updated: DraftRecord = {
        ...record,
        text: next.current.text,
        layout: next.current.layout,
        past: next.past,
        future: next.future,
        revision: record.revision + 1,
        updatedAt: this.clock.isoNow(),
      };
      await caller.write();
      // The effect boundary: nothing is awaited between this check and the write.
      caller.instance?.(instanceOf(record));
      await this.writeDraft(source, updated, false);
      return this.view(updated, source, caller.principalId);
    });
  }

  /** The caller's own draft at the revision they named, or a refusal that says which it is not. */
  private async ownDraft(
    source: WorkflowSource,
    params: { workflowId: string; expectedRevision: number },
    caller: DraftCaller,
  ): Promise<DraftRecord> {
    const record = await this.findDraft(source, params.workflowId);
    if (!record) refuse("This draft no longer exists. Open the workflow again.");
    if (record.owner !== caller.principalId)
      invalid("This draft belongs to someone else. It can be read here, not changed.");
    if (record.revision !== params.expectedRevision)
      refuse("The draft changed in another window. Reload it before editing again.");
    return record;
  }

  /**
   * What a starter's publish will do with each template (#1377), bound into the review token:
   * its path, whether it is written or kept, and the bytes concerned - the text to write, or
   * the file already there. A template that appears, changes or goes between review and
   * publish changes the plan, so publish asks for a new review instead of quietly doing
   * something other than what was reviewed.
   */
  private async templatePlan(record: DraftRecord, source: WorkflowSource): Promise<string[][]> {
    const rows = source.created?.templates ?? [];
    return Promise.all(
      (record.templates ?? []).map(async (template) => {
        const kept = rows.find((row) => row.id === template.id)?.kept !== false;
        if (!kept) return [template.id, template.path, "write", sha256(template.text ?? "")];
        // A kept template's bytes are read only once its path has passed the same containment
        // as a written one, and bytes that cannot be verified refuse the review outright.
        const path = resolve(this.options.baseDir, ...template.path.split("/"));
        await this.contained(path, `The template '${template.id}'`);
        const there = await readBounded(path).catch((error: unknown) => {
          if (error instanceof OrreryError)
            invalid(
              `The template '${template.id}' at ${template.path} cannot be verified: it is not a bounded regular file.`,
            );
          return missingAsUndefined(error);
        });
        if (there !== undefined) return [template.id, template.path, "keep", sha256(there)];
        // No file at its path: kept because the active catalog registers that id elsewhere.
        // The catalog's own revision is its generation, which changes whenever it does.
        const generation = (await this.options.readConfig()).generation?.activeGeneration;
        if (generation === undefined)
          invalid(`The template '${template.id}' cannot be verified: there is no active configuration generation.`);
        return [template.id, template.path, "keep", `registered@${generation}`];
      }),
    );
  }

  /**
   * Every file publish writes besides the workflow's text (#1892), as it would write it now: a
   * starter's templates still to write (every one not kept, and not since appeared - a template
   * already in the workspace is never overwritten) and the layout sidecar, with the bytes there now.
   * Only reads: each path, the workflow file's included, is verified inside the configuration
   * directory, reached without a symlink, though it may not exist yet. Review shows it and binds it
   * into the token; publish writes exactly it.
   */
  private async publishWrites(record: DraftRecord, source: WorkflowSource) {
    const created = source.created;
    const toWrite = (record.templates ?? []).filter(
      (template): template is { id: string; path: string; text: string } =>
        template.text !== undefined && created?.templates?.find((t) => t.id === template.id)?.kept === false,
    );
    const templatePaths = toWrite.map((template) => resolve(this.options.baseDir, ...template.path.split("/")));
    const layoutPath = this.layoutPath(source.path, record.workflowId);
    await this.contained(source.path, "The workflow");
    await this.contained(layoutPath, "The workflow's layout file");
    for (const path of templatePaths) await this.contained(path, "A starter's template");
    const previousLayout = await readBounded(layoutPath).catch(missingAsUndefined);
    const layoutText = layoutFileText(record.workflowId, record.layout);
    const writes: WorkflowDraftWrites = {
      path: this.shown(source.path),
      templates: toWrite.map((template, index) => ({
        id: template.id,
        path: this.shown(templatePaths[index]!),
        text: template.text,
      })),
      layout: { path: this.shown(layoutPath), before: previousLayout ?? null, after: layoutText },
    };
    return { writes, toWrite, templatePaths, layoutPath, previousLayout, layoutText };
  }

  private prepareReview(
    record: DraftRecord,
    source: WorkflowSource,
    plan: string[][],
    writes: WorkflowDraftWrites,
  ): WorkflowDraftReview {
    if (source.revision !== record.base.revision)
      refuse(
        source.created
          ? fileExists(source.created.path)
          : "The workflow file changed since this draft was taken. Discard the draft and start again.",
      );
    const nextVersion = nextWorkflowVersion(record.base.version);
    const document = parseDocument(record.text);
    if (document.errors.length) invalid("The draft's YAML does not parse.");
    document.set("version", nextVersion);
    const text = document.toString();
    return {
      revision: record.revision,
      baseVersion: record.base.version,
      nextVersion,
      baseText: source.text,
      text,
      reviewToken: sha256(
        JSON.stringify([
          record.workflowId,
          record.revision,
          record.base.revision,
          sha256(text),
          ...(plan.length ? [plan] : []),
          // Where each file goes, and the layout sidecar's bytes now and as publish writes them (#1892).
          [
            writes.path,
            writes.templates.map((t) => [t.id, t.path, sha256(t.text)]),
            writes.layout.path,
            writes.layout.before === null ? null : sha256(writes.layout.before),
            sha256(writes.layout.after),
          ],
        ]),
      ),
      writes,
    };
  }

  private view(record: DraftRecord, source: WorkflowSource, principalId: string): WorkflowDraftView {
    const issues = this.issues(record.text, record.workflowId, pendingTemplates(record));
    const current = source.revision === record.base.revision;
    const dirty = record.text !== record.base.text || !isDeepStrictEqual(record.layout, record.base.layout);
    const errors = issues.filter((issue) => issue.severity === "error").length;
    const you = record.owner === principalId;
    const created = source.created;
    const publishBlocked = !you
      ? "Only the person who opened this draft can publish it."
      : !current
        ? created
          ? fileExists(created.path)
          : "The workflow file changed since this draft was taken. Discard the draft and start again."
        : created && !created.covered
          ? uncovered(created.path, created.pattern)
          : created && uncoveredTemplate(created)
            ? uncoveredTemplate(created)
            : !dirty
              ? "Nothing has changed yet."
              : errors
                ? `${plural(errors, "validation error")} to fix before publishing.`
                : undefined;
    const document = toDocument(record.text);
    const customNodeTypes = this.customNodeTypes();
    return {
      workflowId: record.workflowId,
      owner: { principalId: record.owner, you },
      revision: record.revision,
      createdAt: record.createdAt,
      updatedAt: record.updatedAt,
      base: {
        version: record.base.version,
        revision: record.base.revision,
        current,
        text: record.base.text,
        document: toDocument(record.base.text) ?? null,
      },
      text: record.text,
      ...(document !== undefined ? { document } : {}),
      layout: record.layout,
      issues,
      dirty,
      canUndo: you && record.past.length > 0,
      canRedo: you && record.future.length > 0,
      ...(publishBlocked !== undefined ? { publishBlocked } : {}),
      ...(customNodeTypes ? { customNodeTypes } : {}),
      ...(created ? { created } : {}),
    };
  }

  /** Sorted and de-duplicated; a provider that throws (no generation yet) offers none. */
  private customNodeTypes(): string[] | undefined {
    let types: readonly string[] | undefined;
    try {
      types = this.options.customNodeTypes?.();
    } catch {
      return undefined;
    }
    if (!types) return undefined;
    return [...new Set(types.filter((type) => /^custom:[a-z0-9][a-z0-9-]*$/.test(type)))].sort();
  }

  /**
   * Without an active generation there is nothing to check templates, agents and workflows
   * against, and a draft that looks clean here might not be (#182): the schema and graph
   * findings still show, and one whole-workflow error says why the draft is not validated,
   * which keeps it from publishing.
   */
  private issues(text: string, workflowId: string, pending: readonly string[] = []): DraftIssue[] {
    const context = this.options.validationContext();
    // A starter's templates (#1377) are written when the draft publishes: until then they
    // count as present, or the draft could never validate and so never publish.
    const withPending =
      context && pending.length
        ? { ...context, hasTemplate: (id: string) => pending.includes(id) || (context.hasTemplate?.(id) ?? true) }
        : context;
    const issues = validateDraft(text, workflowId, withPending ?? {});
    if (context) return issues;
    return [{ severity: "error", message: UNVALIDATED, path: "", graph: [] }, ...issues];
  }

  /* ---------- files ---------- */

  /** The workflow's source file, or why it cannot be edited here. */
  private async locate(workflowId: string): Promise<{ source?: WorkflowSource; reason?: string }> {
    const view = await this.options.readConfig();
    const config = parseOrreryConfig(view.config.parsed);
    if (managed(config.workflows)) return { reason: "Workflows from a managed release are read-only here." };
    let found: WorkflowSource | undefined;
    // The last file wins on a duplicate id, as the registry does when it loads them.
    for (const file of await this.scan(config.workflows))
      if (file.id === workflowId)
        found = { path: file.path, text: file.text, revision: sha256(file.text), version: file.version };
    if (!found) {
      const created = await this.locateNew(workflowId, config.workflows, config.templates);
      if (created) return { source: created };
      throw new OrreryError("WORKFLOW_NOT_FOUND", `workflow '${workflowId}' is not configured`);
    }
    if (found.path.endsWith(".json")) return { source: found, reason: "JSON workflows are read-only here." };
    try {
      await this.writable(found.path);
    } catch {
      return { source: found, reason: "This workflow lives outside the configuration directory." };
    }
    const linked = await this.linkedFolder(found);
    return { source: found, ...(linked === undefined ? {} : { reason: linked }) };
  }

  /** Every registered workflow file that parses, in the registry's order. */
  private async scan(patterns: string[]): Promise<ScannedWorkflow[]> {
    const paths = await expandPatterns(patterns, this.options.baseDir);
    if (paths.length > 500) invalid("Too many workflow files to search.");
    const files: ScannedWorkflow[] = [];
    for (const path of paths) {
      let text: string;
      try {
        text = await readBounded(path);
      } catch {
        continue;
      }
      try {
        const { id, version, name } = parseWorkflow(text, path);
        files.push({ path, text, id, version, name });
      } catch {
        continue;
      }
    }
    return files;
  }

  /** A never-published draft's pseudo-source: no file yet, an empty base. */
  private async locateNew(
    workflowId: string,
    patterns: string[],
    templatePatterns: string[],
  ): Promise<WorkflowSource | undefined> {
    const record = await this.findDraft(this.newHome(), workflowId);
    if (!record?.created) return undefined;
    return this.newSource(record.created.path, patterns, record.templates, templatePatterns);
  }

  private async newSource(
    rel: string,
    patterns: string[],
    templates: DraftRecord["templates"] = undefined,
    templatePatterns: string[] = [],
  ): Promise<WorkflowSource> {
    const path = resolve(this.options.baseDir, ...rel.split("/"));
    const exists = await this.present(rel);
    const covered = coveredBy(patterns, rel, this.options.baseDir);
    let starter: Pick<NonNullable<WorkflowSource["created"]>, "templates" | "templatePattern"> = {};
    if (templates) {
      const rows = await Promise.all(
        templates.map(async (template) => ({
          id: template.id,
          path: template.path,
          // Kept when it was there at creation, or appeared since: a template is never overwritten.
          kept: template.text === undefined || (await this.present(template.path)),
          covered: coveredBy(templatePatterns, template.path, this.options.baseDir),
        })),
      );
      const uncovered = rows.find((row) => !row.kept && !row.covered);
      starter = {
        templates: rows,
        ...(uncovered ? { templatePattern: `${uncovered.path.split("/")[0]}/**/*.md` } : {}),
      };
    }
    return {
      path,
      text: "",
      revision: exists ? "exists" : NEW_BASE_REVISION,
      version: NEW_BASE_VERSION,
      created: { path: rel, covered, ...(covered ? {} : { pattern: `${posix.dirname(rel)}/*.yaml` }), ...starter },
    };
  }

  /** Whether anything is at a path relative to the configuration directory. */
  private async present(rel: string): Promise<boolean> {
    return lstat(resolve(this.options.baseDir, ...rel.split("/"))).then(
      () => true,
      (error: unknown) => {
        const code = (error as { code?: string }).code;
        if (code === "ENOENT" || code === "ENOTDIR") return false;
        throw error;
      },
    );
  }

  /**
   * A starter's templates (#1377), each checked to parse with the id it is sent under, placed
   * in the templates folder, and marked kept - no text - when the workspace already has it,
   * as a file at that path or a registered template with that id.
   */
  private async starterTemplates(
    sent: readonly { id: string; text: string }[],
    templatePatterns: string[],
  ): Promise<NonNullable<DraftRecord["templates"]>> {
    const target = createTarget(templatePatterns, this.options.baseDir, TEMPLATE_KIND);
    if ("reason" in target) invalid("Templates from a managed release are read-only here.");
    const registered = this.options.validationContext()?.hasTemplate;
    const seen = new Set<string>();
    const out: NonNullable<DraftRecord["templates"]> = [];
    for (const template of sent) {
      if (seen.has(template.id)) invalid(`The starter sends the template '${template.id}' twice.`);
      seen.add(template.id);
      let parsed;
      try {
        parsed = parsePromptTemplate(template.text, template.id);
      } catch {
        invalid(`The starter's template '${template.id}' does not parse.`);
      }
      if (parsed.id !== template.id) invalid(`The starter's template '${template.id}' names itself '${parsed.id}'.`);
      if (template.text.length > MAX_TEXT) invalid(`The starter's template '${template.id}' is too large.`);
      const path = posix.join(target.folder, `${template.id}.md`);
      const kept = registered?.(template.id) === true || (await this.present(path));
      out.push(kept ? { id: template.id, path } : { id: template.id, path, text: template.text });
    }
    return out;
  }

  /** Where the never-published drafts live; a pseudo-source so the draft helpers take it. */
  private newHome(): WorkflowSource {
    return {
      path: join(this.options.baseDir, DRAFTS_DIR, NEW_DIR, "_"),
      text: "",
      revision: NEW_BASE_REVISION,
      version: NEW_BASE_VERSION,
      created: { path: "", covered: false },
    };
  }

  private async editable(workflowId: string): Promise<WorkflowSource> {
    const located = await this.locate(workflowId);
    if (!located.source || located.reason !== undefined) invalid(located.reason ?? "This workflow cannot be edited.");
    return located.source;
  }

  /**
   * A path publish or a new draft writes, which may not exist yet (#1373): the workflow file,
   * its `.layout` sidecar, or the never-published drafts folder. The path itself, or else its
   * nearest existing ancestor, must resolve to the same place inside the configuration
   * directory as it names, so no symlink on the way is followed. Checked before any directory
   * is made or anything read, so a refusal has no side effects.
   */
  private async contained(path: string, what: string): Promise<void> {
    const root = resolve(this.options.baseDir);
    const base = await realpath(root);
    const target = resolve(path);
    const inside = (rel: string) => rel !== "" && rel !== ".." && !rel.startsWith(`..${sep}`) && !isAbsolute(rel);
    // An absolute pattern may name the configuration directory by either spelling.
    const from = inside(relative(root, target)) ? root : inside(relative(base, target)) ? base : undefined;
    const refused = () => invalid(`${what} must live inside the configuration directory, reached without a symlink.`);
    if (from === undefined) refused();
    let ancestor = target;
    for (;;) {
      const real = await realpath(ancestor).catch(missingAsUndefined);
      if (real !== undefined) {
        if (ancestor !== from && relative(base, real) !== relative(from!, ancestor)) refused();
        return;
      }
      const parent = dirname(ancestor);
      if (parent === ancestor) invalid(`${what} cannot be verified.`);
      ancestor = parent;
    }
  }

  /** A path for a refusal: relative to the configuration directory where it is inside it. */
  private shown(path: string): string {
    const rel = relative(this.options.baseDir, path);
    return rel.startsWith("..") || isAbsolute(rel) ? path : rel.split(sep).join("/");
  }

  private async writable(path: string): Promise<void> {
    const base = await realpath(this.options.baseDir),
      parent = await realpath(dirname(path));
    const rel = relative(base, parent);
    if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel))
      invalid("The workflow must live inside the configuration directory.");
    if (parent !== resolve(dirname(path))) invalid("The workflow directory traverses a symlink.");
  }

  /**
   * Why the folders beside a workflow file cannot be used: a draft or a layout kept through a
   * link would be read from, or written to, wherever the link points.
   */
  private async linkedFolder(source: Pick<WorkflowSource, "path">): Promise<string | undefined> {
    for (const name of [DRAFTS_DIR, LAYOUT_DIR]) {
      const dir = join(dirname(source.path), name);
      if ((await lstat(dir).catch(missingAsUndefined))?.isSymbolicLink())
        return `The folder ${this.shown(dir)} is a symlink. Replace it with a real folder to edit this workflow.`;
    }
    return undefined;
  }

  private draftsDir(source: WorkflowSource): string {
    return source.created ? join(this.options.baseDir, DRAFTS_DIR, NEW_DIR) : join(dirname(source.path), DRAFTS_DIR);
  }
  private draftPath(source: WorkflowSource, workflowId: string, owner: string): string {
    // A principal id is the daemon's, but it is not a filename: hash it.
    return join(this.draftsDir(source), `${workflowId}@${sha256(owner).slice(0, 16)}.json`);
  }
  private layoutPath(sourcePath: string, workflowId: string): string {
    return join(dirname(sourcePath), LAYOUT_DIR, `${workflowId}.json`);
  }

  /** One lock per workflow: the draft's revision check and its write happen inside it. */
  private async locked<T>(
    source: WorkflowSource,
    workflowId: string,
    command: () => Promise<T>,
    options: { make?: boolean } = {},
  ): Promise<T> {
    const dir = await this.verifiedDrafts(source);
    // A command that needs a draft never makes the folder one would live in (#1892): none there, no draft.
    if (options.make === false) {
      if (!(await present(dir))) refuse("This draft no longer exists. Open the workflow again.");
    } else await mkdir(dir, { recursive: true });
    return withFileLock(join(dir, `${workflowId}.lock`), command);
  }

  /**
   * The drafts folder, verified before it is read, made or written. For a never-published
   * workflow (#1373), `.drafts/new` is not beside a file already checked, so it is held to the
   * same containment as publish; beside a workflow file, the folder must not be a link.
   */
  private async verifiedDrafts(source: WorkflowSource): Promise<string> {
    const dir = this.draftsDir(source);
    if (source.created) await this.contained(dir, "The new-workflow drafts folder");
    else await this.refuseLinked(source);
    return dir;
  }

  private async findDraft(source: WorkflowSource, workflowId: string): Promise<DraftRecord | undefined> {
    const dir = await this.verifiedDrafts(source);
    const names = await readdir(dir).catch((error: unknown) => {
      if ((error as { code?: string }).code === "ENOENT") return [] as string[];
      throw error;
    });
    const mine = names.filter((name) => name.startsWith(`${workflowId}@`) && name.endsWith(".json")).sort();
    for (const name of mine) {
      const parsed = DraftRecordSchema.safeParse(JSON.parse(await readBounded(join(dir, name), MAX_DRAFT_BYTES)));
      if (parsed.success && parsed.data.workflowId === workflowId) return parsed.data;
    }
    return undefined;
  }

  private async writeDraft(source: WorkflowSource, record: DraftRecord, create: boolean): Promise<void> {
    const path = this.draftPath(source, record.workflowId, record.owner);
    if (basename(path) !== basename(path).replace(/[\\/]/g, "")) invalid("Draft name is invalid.");
    const text = JSON.stringify(record) + "\n";
    if (Buffer.byteLength(text, "utf8") > MAX_DRAFT_BYTES)
      invalid(
        record.templates?.some((template) => template.text !== undefined)
          ? "The draft with this starter's templates would be too large to save. Start from a smaller starter."
          : "The draft would be too large to save. Undo history is kept within a bound; make a smaller change.",
      );
    await atomicSource(path, text, create);
  }

  private async refuseLinked(source: Pick<WorkflowSource, "path">): Promise<void> {
    const linked = await this.linkedFolder(source);
    if (linked !== undefined) invalid(linked);
  }

  private async publishedLayout(sourcePath: string, workflowId: string): Promise<DraftLayout> {
    await this.refuseLinked({ path: sourcePath });
    const text = await readBounded(this.layoutPath(sourcePath, workflowId)).catch(missingAsUndefined);
    if (text === undefined) return emptyLayout();
    const parsed = LayoutFileSchema.safeParse(safeJson(text));
    return parsed.success && parsed.data.workflowId === workflowId ? { graphs: parsed.data.graphs } : emptyLayout();
  }
}

/* ---------- operations ---------- */

type Path = (string | number)[];

/** Apply a batch to the draft's text and layout; all of it, or a refusal naming the step. */
export function applyOperations(
  text: string,
  layout: DraftLayout,
  ops: DraftOperation[],
  workflowId: string,
): Snapshot {
  const document = parseDocument(text);
  if (document.errors.length) invalid("The draft's YAML does not parse.");
  const graphs = editableGraphs(layout.graphs);
  ops.forEach((op, index) => {
    try {
      applyOne(document, graphs, op);
    } catch (error) {
      if (error instanceof OrreryError || error instanceof ProtocolFault) {
        throw new OrreryError("CONFIG_INVALID", ops.length > 1 ? `Step ${index + 1}: ${error.message}` : error.message);
      }
      throw error;
    }
  });
  const next = document.toString();
  if (next.length > MAX_TEXT) invalid("The workflow would exceed the editing bound.");
  const reparsed = parseDocument(next);
  if (reparsed.errors.length) invalid("That change would leave the YAML unreadable.");
  if (reparsed.get("id") !== workflowId) invalid("A draft cannot change the workflow's id.");
  return { text: next, layout: { graphs: pruneLayout(graphs) } };
}

/** A map with no prototype: graph and node names are the author's, and `__proto__` is just a name. */
function record<T>(from: Record<string, T> = {}): Record<string, T> {
  return Object.assign(Object.create(null) as Record<string, T>, from);
}

/** A copy of the pins to edit, where a name only ever reaches what was filed under it. */
function editableGraphs(graphs: DraftLayout["graphs"]): DraftLayout["graphs"] {
  return record(Object.fromEntries(Object.entries(graphs).map(([key, pins]) => [key, record(pins)])));
}

function applyOne(document: Document, graphs: DraftLayout["graphs"], op: DraftOperation): void {
  if (op.op === "setWorkflow") {
    if (op.name !== undefined) document.set("name", op.name);
    if (op.description === null) document.delete("description");
    else if (op.description !== undefined) document.set("description", op.description);
    // An empty scope is no scope: removing it keeps the file what a person would write.
    if (op.capabilities === null || (op.capabilities && Object.keys(op.capabilities).length === 0))
      deletePreserving(document, [], "capabilities", "The workflow's capabilities");
    else if (op.capabilities !== undefined)
      setPreserving(document, [], "capabilities", op.capabilities, "The workflow's capabilities");
    // What Launch work asks for (#1376). Merged, so a comment beside an input that did not
    // change survives; an empty map is no map, as with capabilities.
    for (const [key, where] of [
      ["vars", "The workflow's variables"],
      ["inputs", "The workflow's input descriptions"],
      ["inputSchema", "The workflow's launch inputs"],
    ] as const) {
      const value = op[key];
      if (value === undefined) continue;
      if (value === null || Object.keys(value).length === 0) deletePreserving(document, [], key, where);
      else setPreserving(document, [], key, value, where);
    }
    return;
  }
  const prefix = graphPrefix(document, op.graph);
  const nodes = mapAt(document, [...prefix, "nodes"]);
  const key = draftGraphKey(op.graph);
  const requireNode = (id: string) => {
    if (!nodes.has(id)) invalid(`There is no node named '${id}'.`);
  };
  switch (op.op) {
    case "addNode":
    case "insertNode": {
      if (nodes.has(op.id)) invalid(`A node named '${op.id}' already exists.`);
      if (
        op.node.type === "start" &&
        Object.values(nodes.toJSON() as Record<string, { type?: unknown }>).some((n) => n?.type === "start")
      )
        invalid("A graph has exactly one start node.");
      appendPair(document, nodes, op.id, op.node);
      if (op.op === "insertNode") {
        const edges = edgesAt(document, prefix);
        const edge = edgeAt(edges, op.edge);
        const to = edge.get("to");
        edge.set("to", op.id);
        const next = createLike(document, edges, { from: op.id, to });
        edges.items.splice(op.edge + 1, 0, next);
      }
      return;
    }
    case "updateNode": {
      requireNode(op.id);
      const nodePath = [...prefix, "nodes", op.id];
      const node = mapAt(document, nodePath);
      for (const [field, value] of Object.entries(op.set ?? {})) {
        if (field === "type") invalid("Change a node's type with changeType.");
        if (value === undefined) continue;
        // A capability scope is edited node by node, so comments and anchors beside the change survive.
        if (field === "capabilities") setPreserving(document, nodePath, field, value, `${op.id}'s capabilities`);
        else node.set(field, document.createNode(value));
      }
      for (const field of op.unset ?? []) {
        if (field === "type") invalid("A node keeps its type.");
        if (field === "capabilities") deletePreserving(document, nodePath, field, `${op.id}'s capabilities`);
        else node.delete(field);
      }
      return;
    }
    case "changeType": {
      requireNode(op.id);
      if (op.type === "start") invalid("Add a start node rather than converting one.");
      mapAt(document, [...prefix, "nodes", op.id]).set("type", op.type);
      return;
    }
    case "renameNode": {
      requireNode(op.id);
      if (op.id === op.to) return;
      if (nodes.has(op.to)) invalid(`A node named '${op.to}' already exists.`);
      const pair = nodes.items.find((item) => keyOf(item) === op.id)!;
      if (isScalar(pair.key)) pair.key.value = op.to;
      else pair.key = document.createNode(op.to);
      const edges = optionalEdges(document, prefix);
      for (const edge of edges?.items ?? []) {
        if (!isMap(edge)) continue;
        if (edge.get("from") === op.id) edge.set("from", op.to);
        if (edge.get("to") === op.id) edge.set("to", op.to);
      }
      if (document.getIn([...prefix, "start"]) === op.id) document.setIn([...prefix, "start"], op.to);
      // Artifact inputs name the node that produced them; the graph is their namespace.
      for (const item of nodes.items) renameFromNode(item.value, op.id, op.to);
      const pins = graphs[key];
      if (pins?.[op.id]) {
        pins[op.to] = pins[op.id]!;
        delete pins[op.id];
      }
      return;
    }
    case "removeNode": {
      requireNode(op.id);
      nodes.delete(op.id);
      if (op.detach) {
        const edges = optionalEdges(document, prefix);
        if (edges)
          for (let i = edges.items.length - 1; i >= 0; i--) {
            const edge = edges.items[i];
            if (isMap(edge) && (edge.get("from") === op.id || edge.get("to") === op.id)) edges.items.splice(i, 1);
          }
      }
      delete graphs[key]?.[op.id];
      return;
    }
    case "moveNode": {
      requireNode(op.id);
      if (op.before !== undefined) requireNode(op.before);
      if (op.before === op.id) return;
      const at = nodes.items.findIndex((item) => keyOf(item) === op.id);
      const [pair] = nodes.items.splice(at, 1);
      const before = op.before === undefined ? -1 : nodes.items.findIndex((item) => keyOf(item) === op.before);
      if (before === -1) nodes.items.push(pair!);
      else nodes.items.splice(before, 0, pair!);
      return;
    }
    case "addEdge": {
      requireNode(op.from);
      requireNode(op.to);
      const edges = edgesAt(document, prefix);
      edges.items.push(
        createLike(document, edges, {
          from: op.from,
          to: op.to,
          ...(op.when !== undefined ? { when: op.when } : {}),
          ...(op.label !== undefined ? { label: op.label } : {}),
        }),
      );
      return;
    }
    case "updateEdge": {
      const edge = edgeAt(edgesAt(document, prefix), op.index);
      if (op.from !== undefined) {
        requireNode(op.from);
        edge.set("from", op.from);
      }
      if (op.to !== undefined) {
        requireNode(op.to);
        edge.set("to", op.to);
      }
      if (op.when === null) edge.delete("when");
      else if (op.when !== undefined) edge.set("when", op.when);
      if (op.label === null) edge.delete("label");
      else if (op.label !== undefined) edge.set("label", op.label);
      return;
    }
    case "removeEdge": {
      const edges = edgesAt(document, prefix);
      edgeAt(edges, op.index);
      edges.items.splice(op.index, 1);
      return;
    }
    case "setStart": {
      requireNode(op.id);
      document.setIn([...prefix, "start"], op.id);
      return;
    }
    case "place": {
      requireNode(op.id);
      (graphs[key] ??= record())[op.id] = { x: Math.round(op.x), y: Math.round(op.y) };
      return;
    }
    case "unpin": {
      delete graphs[key]?.[op.id];
      return;
    }
    case "tidy": {
      delete graphs[key];
      return;
    }
  }
}

/** The YAML path of a graph: `[]` for the root, `nodes.<id>.body.graph` and the like below it. */
function graphPrefix(document: Document, path: DraftGraphPath | undefined): Path {
  let prefix: Path = [];
  for (const step of path ?? []) {
    const type = document.getIn([...prefix, "nodes", step.node, "type"]);
    const slot =
      type === "loop" && step.branch === undefined && !step.forEach
        ? ["body", "graph"]
        : type === "parallel" && step.branch !== undefined
          ? ["branches", step.branch, "graph"]
          : type === "parallel" && step.forEach
            ? ["forEach", "body", "graph"]
            : undefined;
    if (!slot) invalid(`'${step.node}' has no inline graph there.`);
    prefix = [...prefix, "nodes", step.node, ...slot];
    if (!isMap(document.getIn([...prefix, "nodes"])))
      invalid(`'${step.node}' runs another workflow, not an inline graph.`);
  }
  return prefix;
}

function mapAt(document: Document, path: Path): YAMLMap {
  const node = document.getIn(path, true);
  if (!isMap(node)) invalid(`Expected a mapping at ${path.join(".")}.`);
  return node;
}

function optionalEdges(document: Document, prefix: Path): YAMLSeq | undefined {
  const node = document.getIn([...prefix, "edges"], true);
  return isSeq(node) ? node : undefined;
}

function edgesAt(document: Document, prefix: Path): YAMLSeq {
  const existing = optionalEdges(document, prefix);
  if (existing) return existing;
  document.setIn([...prefix, "edges"], document.createNode([]));
  return optionalEdges(document, prefix)!;
}

function edgeAt(edges: YAMLSeq, index: number): YAMLMap {
  const edge = edges.items[index];
  if (!isMap(edge)) invalid(`There is no edge ${index}.`);
  return edge;
}

const keyOf = (item: Pair): unknown => (isScalar(item.key) ? item.key.value : item.key);

/** A new collection styled like its siblings: an edge list written in flow maps gets a flow map. */
function createLike(document: Document, siblings: YAMLSeq, value: Record<string, unknown>) {
  const node = document.createNode(value) as YAMLMap;
  const last = siblings.items.at(-1);
  if (isMap(last)) node.flow = Boolean(last.flow);
  else node.flow = true;
  return node;
}

/** Append a node keeping the file's rhythm: a blank line before it when the others have one. */
function appendPair(document: Document, nodes: YAMLMap, id: string, value: Record<string, unknown>): void {
  const pair = document.createPair(id, value);
  const previous = nodes.items.at(-1);
  if (previous && isScalar(previous.key) && previous.key.spaceBefore && isScalar(pair.key)) pair.key.spaceBefore = true;
  nodes.items.push(pair);
}

/**
 * Set `key` on `parent` to `value`, touching only the YAML nodes whose value changes (#335).
 * Untouched keys and list items keep their comments, quoting and anchors; an alias whose value
 * is unchanged stays an alias. A change that would rewrite an anchored or aliased node is
 * refused rather than silently breaking the shared value: the person edits the YAML instead.
 */
function setPreserving(document: Document, path: Path, key: string, value: unknown, where: string): void {
  const parent = path.length ? mapAt(document, path) : document.contents;
  if (!isMap(parent)) invalid("Expected a mapping at the top of the workflow.");
  const existing = parent.get(key, true) as unknown;
  if (isNode(existing) && isDeepStrictEqual(resolved(document, existing), value)) return;
  refuseSharedPath(document, path, where);
  if (existing === undefined || existing === null) {
    parent.set(key, document.createNode(value));
    return;
  }
  const next = mergeNode(document, existing as Node, value, where);
  if (next !== existing) parent.set(key, next);
}

function deletePreserving(document: Document, path: Path, key: string, where: string): void {
  const parent = path.length ? mapAt(document, path) : document.contents;
  if (!isMap(parent) || !parent.has(key)) return;
  refuseSharedPath(document, path, where);
  const existing = parent.get(key, true) as unknown;
  if (isNode(existing)) refuseIfShared(existing, where);
  parent.delete(key);
}

const resolved = (document: Document, node: Node): unknown =>
  isAlias(node) ? node.resolve(document)?.toJS(document) : node.toJS(document);

/**
 * Refuse a capability edit when any YAML node enclosing the field is shared: an anchor on the
 * workflow, a graph or the step means another scope reads the same mapping, so changing it here
 * would change that scope too.
 */
function refuseSharedPath(document: Document, path: Path, where: string): void {
  let node: unknown = document.contents;
  for (let i = 0; ; i++) {
    if (isAlias(node) || (isNode(node) && (node as { anchor?: string }).anchor))
      invalid(
        `${where} sit inside a YAML anchor or alias shared with another part of the file, so this change would alter that part too. Edit the workflow's YAML to change it.`,
      );
    if (i === path.length) return;
    node = isMap(node) || isSeq(node) ? node.get(path[i], true) : undefined;
  }
}

function mergeNode(document: Document, node: Node, value: unknown, where: string): Node {
  if (isDeepStrictEqual(resolved(document, node), value)) return node;
  refuseIfShared(node, where, true);
  if (isMap(node) && isPlainObject(value)) {
    for (const item of [...node.items]) {
      const k = keyOf(item);
      if (typeof k !== "string" || !(k in value) || value[k] === undefined) {
        if (isNode(item.value)) refuseIfShared(item.value, where);
        node.items.splice(node.items.indexOf(item), 1);
      }
    }
    for (const [k, v] of Object.entries(value)) {
      if (v === undefined) continue;
      const child = node.get(k, true) as unknown;
      if (isNode(child)) {
        const merged = mergeNode(document, child, v, where);
        if (merged !== child) node.set(k, merged);
      } else node.set(k, document.createNode(v));
    }
    return node;
  }
  if (isSeq(node) && Array.isArray(value)) {
    const unused = [...node.items];
    const items = value.map((v) => {
      const index = unused.findIndex(
        (item) =>
          isNode(item) &&
          isDeepStrictEqual(isAlias(item) ? item.resolve(document)?.toJS(document) : item.toJS(document), v),
      );
      if (index >= 0) return unused.splice(index, 1)[0];
      return document.createNode(v);
    });
    for (const item of unused) if (isNode(item)) refuseIfShared(item, where);
    node.items = items;
    return node;
  }
  if (isScalar(node) && (value === null || typeof value !== "object")) {
    node.value = value;
    return node;
  }
  return document.createNode(value);
}

/**
 * Refuse to rewrite or drop a node another part of the file shares: an alias, or a subtree
 * carrying an anchor. With `self`, only the node itself counts (its children are merged one by one).
 */
function refuseIfShared(node: Node, where: string, self = false): void {
  const shared = (n: unknown): boolean =>
    isAlias(n) ||
    (isNode(n) && Boolean((n as { anchor?: string }).anchor)) ||
    (!self && isMap(n) && n.items.some((item) => shared(item.key) || shared(item.value))) ||
    (!self && isSeq(n) && n.items.some(shared));
  if (shared(node))
    invalid(
      `${where} use a YAML anchor or alias, so this change would alter a value shared elsewhere in the file. Edit the workflow's YAML to change it.`,
    );
}

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function renameFromNode(value: unknown, from: string, to: string): void {
  if (isMap(value)) {
    for (const item of value.items) {
      if (keyOf(item) === "graph") continue;
      if (keyOf(item) === "fromNode" && isScalar(item.value) && item.value.value === from) item.value.value = to;
      else renameFromNode(item.value, from, to);
    }
  } else if (isSeq(value)) for (const item of value.items) renameFromNode(item, from, to);
}

function pruneLayout(graphs: DraftLayout["graphs"]): DraftLayout["graphs"] {
  return Object.fromEntries(
    Object.entries(graphs)
      .filter(([, pins]) => Object.keys(pins).length > 0)
      .map(([key, pins]) => [key, { ...pins }]),
  );
}

function trimHistory(entries: Snapshot[]): Snapshot[] {
  let kept = entries.slice(-MAX_HISTORY);
  let bytes = kept.reduce((sum, entry) => sum + entry.text.length, 0);
  while (kept.length > 1 && bytes > MAX_HISTORY_BYTES) {
    bytes -= kept[0]!.text.length;
    kept = kept.slice(1);
  }
  return kept;
}

/* ---------- validation ---------- */

const UNVALIDATED =
  "Orrery has no active configuration to check this draft against. It can be published once one is active.";

/**
 * The draft's findings, each placed on a graph and a node or edge. The runtime's own schema
 * and graph validator decide errors and warnings, against the active generation, so a clean
 * draft is one activation accepts; three rules are the editor's (docs/design/70):
 *
 * - an unreachable node is an **error** here, not the runtime's warning (#180) - in an editor,
 *   a node nothing reaches is a node somebody forgot to connect;
 * - a field the node's type does not use is a **warning** - a changed type keeps its old fields
 *   in the draft rather than dropping them, and says so;
 * - an auto-approving gate is a **note**, as is a parallel node with one branch a warning.
 */
export function validateDraft(text: string, workflowId: string, context: ValidationContext): DraftIssue[] {
  const document = parseDocument(text);
  if (document.errors.length)
    return [
      { severity: "error", message: `The YAML does not parse: ${document.errors[0]!.message}`, path: "", graph: [] },
    ];
  const raw: unknown = document.toJS();
  if (!raw || typeof raw !== "object")
    return [{ severity: "error", message: "The workflow is empty.", path: "", graph: [] }];
  const issues: DraftIssue[] = [];
  if ((raw as { id?: unknown }).id !== workflowId)
    issues.push({ severity: "error", message: "A draft cannot change the workflow's id.", path: "id", graph: [] });
  const parsed = WorkflowDefinitionSchema.safeParse(raw);
  if (!parsed.success) {
    for (const issue of fieldIssues(raw, parsed.error.issues).slice(0, 200))
      issues.push({
        severity: "error",
        message: schemaMessage(issue.path, issue.message),
        path: issue.path.join("."),
        ...locate(issue.path),
      });
    return issues;
  }
  let result;
  try {
    result = validateWorkflow(parsed.data, context);
  } catch {
    issues.push({ severity: "error", message: "The workflow could not be validated.", path: "", graph: [] });
    return issues;
  }
  for (const issue of result.errors)
    issues.push({ severity: "error", ...fromValidatorPath(issue.path), message: issue.message });
  // A graph whose start names no node reaches nothing, so every node in it would also be
  // "unreachable": one row for the cause, not one per node for its echo.
  const startless = new Set(
    issues
      .filter((issue) => issue.path.endsWith("start") && /^start node '.*' does not exist$/.test(issue.message))
      .map((issue) => draftGraphKey(issue.graph)),
  );
  for (const issue of result.warnings) {
    const unreachable = /is unreachable from start$/.test(issue.message);
    const placed = fromValidatorPath(issue.path);
    if (unreachable && startless.has(draftGraphKey(placed.graph))) continue;
    issues.push({ severity: unreachable ? "error" : "warning", ...placed, message: issue.message });
  }
  editorFindings(raw, parsed.data, [], [], issues);
  const order = { error: 0, warning: 1, note: 2 } as const;
  return issues.sort((a, b) => order[a.severity] - order[b.severity]);
}

type RawGraph = { nodes?: Record<string, Record<string, unknown> | null>; edges?: unknown };

function editorFindings(
  raw: RawGraph,
  graph: WorkflowGraph,
  path: DraftGraphStep[],
  prefix: string[],
  issues: DraftIssue[],
): void {
  for (const [id, node] of Object.entries(graph.nodes)) {
    const rawNode = raw.nodes?.[id] ?? {};
    const at = [...prefix, "nodes", id].join(".");
    if (!node.type.startsWith("custom:")) {
      const known = new Set(Object.keys(node));
      for (const field of Object.keys(rawNode))
        if (!known.has(field))
          issues.push({
            severity: "warning",
            message: `'${field}' is not used by a ${node.type} node. It is kept in the draft and ignored when the workflow runs.`,
            path: `${at}.${field}`,
            graph: path,
            node: id,
          });
    }
    if (node.type === "gate" && node.autoApproveWhen)
      issues.push({
        severity: "note",
        message: `This gate approves itself when ${node.autoApproveWhen}.`,
        path: `${at}.autoApproveWhen`,
        graph: path,
        node: id,
      });
    nested(id, node, rawNode).forEach(({ step, graph: inner, raw: innerRaw, slot }) =>
      editorFindings(innerRaw, inner, [...path, step], [...prefix, "nodes", id, ...slot], issues),
    );
    if (node.type === "parallel" && node.branches && Object.keys(node.branches).length === 1)
      issues.push({
        severity: "warning",
        message: "This parallel node has one branch; it runs nothing in parallel.",
        path: `${at}.branches`,
        graph: path,
        node: id,
      });
  }
}

function nested(
  id: string,
  node: NodeDef,
  raw: Record<string, unknown>,
): { step: DraftGraphStep; graph: WorkflowGraph; raw: RawGraph; slot: string[] }[] {
  const pick = (value: unknown, ...keys: string[]): RawGraph => {
    let at: unknown = value;
    for (const key of keys) at = at && typeof at === "object" ? (at as Record<string, unknown>)[key] : undefined;
    return at && typeof at === "object" ? at : {};
  };
  const out: { step: DraftGraphStep; graph: WorkflowGraph; raw: RawGraph; slot: string[] }[] = [];
  if (node.type === "loop" && "graph" in node.body)
    out.push({ step: { node: id }, graph: node.body.graph, raw: pick(raw, "body", "graph"), slot: ["body", "graph"] });
  if (node.type === "parallel") {
    for (const [branch, ref] of Object.entries(node.branches ?? {}))
      if ("graph" in ref)
        out.push({
          step: { node: id, branch },
          graph: ref.graph,
          raw: pick(raw, "branches", branch, "graph"),
          slot: ["branches", branch, "graph"],
        });
    const body = node.forEach?.body;
    if (body && "graph" in body)
      out.push({
        step: { node: id, forEach: true },
        graph: body.graph,
        raw: pick(raw, "forEach", "body", "graph"),
        slot: ["forEach", "body", "graph"],
      });
  }
  return out;
}

/** Place a schema or validator path on a graph, a node and an edge. Tolerates the `graph` hop either way. */
export function locate(tokens: readonly PropertyKey[]): { graph: DraftGraphPath; node?: string; edge?: number } {
  const graph: DraftGraphStep[] = [];
  let node: string | undefined;
  let edge: number | undefined;
  const opens = (token: unknown) => token === "nodes" || token === "edges" || token === "start";
  let i = 0;
  while (i < tokens.length) {
    const token = tokens[i];
    if (token === "nodes" && typeof tokens[i + 1] === "string") {
      node = tokens[i + 1] as string;
      edge = undefined;
      i += 2;
      const rest = tokens.slice(i);
      const hop = (offset: number) => (rest[offset] === "graph" ? offset + 1 : offset);
      if (rest[0] === "body" && opens(rest[hop(1)])) {
        graph.push({ node });
        i += hop(1);
        node = undefined;
        continue;
      }
      if (rest[0] === "branches" && typeof rest[1] === "string" && opens(rest[hop(2)])) {
        graph.push({ node, branch: rest[1] });
        i += hop(2);
        node = undefined;
        continue;
      }
      if (rest[0] === "forEach" && rest[1] === "body" && opens(rest[hop(2)])) {
        graph.push({ node, forEach: true });
        i += hop(2);
        node = undefined;
        continue;
      }
      break;
    }
    if (token === "edges" && typeof tokens[i + 1] === "number") {
      edge = tokens[i + 1] as number;
      node = undefined;
      break;
    }
    i++;
  }
  return { graph, ...(node !== undefined ? { node } : {}), ...(edge !== undefined ? { edge } : {}) };
}

/** `workflow(id).nodes.loop.body.edges[2].when` → its tokens, located, with the path kept for the YAML reader. */
function fromValidatorPath(path: string): { path: string; graph: DraftGraphPath; node?: string; edge?: number } {
  const body = path.replace(/^workflow\([^)]*\)\.?/, "");
  const tokens: PropertyKey[] = [];
  for (const part of body.split(".").filter(Boolean)) {
    const match = /^(.*)\[(\d+)\]$/.exec(part);
    if (match) tokens.push(match[1]!, Number(match[2]));
    else tokens.push(part);
  }
  return { path: body, ...locate(tokens) };
}

/** The schema of each built-in node type, to say which of a node's own fields is wrong (#1376). */
const BUILTIN_NODE_SCHEMAS: ReadonlyMap<string, z.ZodType> = new Map<string, z.ZodType>([
  ["start", StartNodeSchema],
  ["end", EndNodeSchema],
  ["agent", AgentNodeSchema],
  ["decision", DecisionNodeSchema],
  ["gate", GateNodeSchema],
  ["set", SetNodeSchema],
  ["loop", LoopNodeSchema],
  ["parallel", ParallelNodeSchema],
  ["subworkflow", SubworkflowNodeSchema],
]);

/**
 * A node is one of several types, so when a field of a built-in node is wrong the union reports
 * it against the node's `type` - "must match pattern /^custom:…/", the last type it tried. That
 * names neither the field nor the problem. A node whose `type` is a built-in one is parsed again
 * with that type's own schema, and its issues replace the union's, on the field they belong to
 * (`nodes.build.produces`), so the editor shows each beside the box it is about (#1376).
 */
function fieldIssues(
  raw: unknown,
  issues: readonly { path: PropertyKey[]; message: string }[],
): { path: PropertyKey[]; message: string }[] {
  const out: { path: PropertyKey[]; message: string; own?: true }[] = [];
  const seen = new Set<string>();
  const push = (issue: { path: PropertyKey[]; message: string; own?: true }) => {
    const key = `${issue.path.map(String).join("\0")}\0${issue.message}`;
    if (seen.has(key)) return;
    seen.add(key);
    out.push(issue);
  };
  const expanded = new Set<string>();
  for (const issue of issues) {
    // The union names the node itself (`nodes.loop`) or its `type` (`nodes.build.type`).
    const n = issue.path.length;
    const prefix =
      issue.path[n - 1] === "type" && issue.path[n - 3] === "nodes"
        ? issue.path.slice(0, n - 1)
        : issue.path[n - 2] === "nodes"
          ? issue.path
          : undefined;
    let node: unknown = raw;
    for (const step of prefix ?? []) node = isPlainObject(node) ? node[step as string] : undefined;
    const schema =
      isPlainObject(node) && typeof node.type === "string" ? BUILTIN_NODE_SCHEMAS.get(node.type) : undefined;
    const own = prefix && schema?.safeParse(node);
    if (!prefix || !own || own.success) {
      const type = isPlainObject(node) ? node.type : undefined;
      // Neither built in nor `custom:<name>`: say that, rather than which pattern it missed.
      if (prefix && typeof type === "string" && !schema && !/^custom:[a-z0-9][a-z0-9-]*$/.test(type))
        push({
          path: [...prefix, "type"],
          message: `'${type}' is not a node type. Use a built-in type or a registered custom:<name>.`,
        });
      else push(issue);
      continue;
    }
    const key = prefix.map(String).join("\0");
    if (expanded.has(key)) continue;
    expanded.add(key);
    // A container's inner graph goes through the same union, so its nodes are placed the same way.
    for (const inner of fieldIssues(node, own.error.issues))
      push({ path: [...prefix, ...inner.path], message: inner.message, own: true });
  }
  // The union's own issues about a node it has now explained are echoes of the ones above.
  return out
    .filter(
      (issue) =>
        issue.own ||
        (!(issue.path.at(-1) === "type" && expanded.has(issue.path.slice(0, -1).map(String).join("\0"))) &&
          !expanded.has(issue.path.map(String).join("\0"))),
    )
    .map(({ path, message }) => ({ path, message }));
}

function schemaMessage(path: readonly PropertyKey[], message: string): string {
  const where = path.length ? path.map(String).join(".") : "workflow";
  return `${where}: ${message}`;
}

/* ---------- small helpers ---------- */

function toDocument(text: string): unknown {
  const document = parseDocument(text);
  return document.errors.length ? undefined : (document.toJS() as unknown);
}

async function readBounded(path: string, max = MAX_TEXT): Promise<string> {
  const stat = await lstat(path);
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size > max) invalid("Expected a bounded regular file.");
  return readFile(path, "utf8");
}

function missingAsUndefined(error: unknown): undefined {
  // ENOTDIR: a file where a folder on the path should be, so nothing is at the path either.
  const code = (error as { code?: string }).code;
  if (code === "ENOENT" || code === "ENOTDIR") return undefined;
  throw error;
}

function safeJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

function plural(count: number, noun: string): string {
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

/* ---------- new workflows (#1373) ---------- */

/** The starter templates a draft still brings, which validation counts as present (#1377). */
function pendingTemplates(record: DraftRecord): string[] {
  return (record.templates ?? []).filter((template) => template.text !== undefined).map((template) => template.id);
}

/** Why a starter's template to write cannot be, when no configured `templates` pattern covers it. */
function uncoveredTemplate(created: NonNullable<WorkflowSource["created"]>): string | undefined {
  const row = created.templates?.find((template) => !template.kept && !template.covered);
  if (!row) return undefined;
  return `${row.path} is not in the configuration's templates paths${created.templatePattern ? `: add ${created.templatePattern} to the configuration` : ""} before publishing.`;
}

/** The published layout record's bytes. */
function layoutFileText(workflowId: string, layout: DraftLayout): string {
  return JSON.stringify({ v: 1, workflowId, graphs: layout.graphs }, null, 2) + "\n";
}

const managed = (patterns: readonly string[]): boolean => patterns.some((pattern) => pattern.includes("${"));

function fileExists(path: string): string {
  return `A file already exists at ${path}, and it is never overwritten. Discard this draft, or create the workflow under another id.`;
}

function uncovered(path: string, pattern: string | undefined): string {
  return `${path} is not in the configuration's workflows paths${pattern ? `: add ${pattern} to the configuration` : ""} before publishing.`;
}

/** A configured pattern, relative to the configuration directory and `/`-separated; undefined when it points outside it. */
function relativePattern(pattern: string, baseDir: string): string | undefined {
  const rel = isAbsolute(pattern) ? relative(baseDir, pattern).split(sep).join("/") : pattern.replace(/\\/g, "/");
  const normal = posix.normalize(rel).replace(/^\.\//, "");
  if (normal === ".." || normal.startsWith("../") || posix.isAbsolute(normal)) return undefined;
  return normal;
}

/** Whether a configured pattern registers the file at `path` (relative, `/`-separated). */
export function coveredBy(patterns: readonly string[], path: string, baseDir: string): boolean {
  return patterns.some((pattern) => {
    const rel = relativePattern(pattern, resolve(baseDir));
    if (rel === undefined) return false;
    return GLOB_CHARS.test(rel) ? posix.matchesGlob(path, rel) : rel === path;
  });
}

/**
 * The folder a new workflow is saved in: the literal folder of the first configured pattern
 * that takes a new `.yaml` file there, or `workflows` with the pattern to add when none does.
 */
interface TargetKind {
  probe: string;
  folder: string;
  pattern: string;
}
const WORKFLOW_KIND: TargetKind = {
  probe: "new-workflow.yaml",
  folder: DEFAULT_NEW_FOLDER,
  pattern: "workflows/*.yaml",
};
/** Templates (#1377): ids are nested paths, so the probe is nested and the pattern recursive. */
const TEMPLATE_KIND: TargetKind = {
  probe: "starter/new-template.md",
  folder: "templates",
  pattern: "templates/**/*.md",
};

/** Where a new prompt template goes (#1379): the same rule as a starter's templates. */
export function templateCreateTarget(patterns: readonly string[], baseDir: string) {
  return createTarget(patterns, baseDir, TEMPLATE_KIND);
}

export function createTarget(
  patterns: readonly string[],
  baseDir: string,
  kind: TargetKind = WORKFLOW_KIND,
): WorkflowCreateTarget | { reason: string } {
  if (managed(patterns)) return { reason: "Workflows from a managed release are read-only here." };
  for (const pattern of patterns) {
    const rel = relativePattern(pattern, baseDir);
    if (rel === undefined || !GLOB_CHARS.test(rel)) continue;
    const literal: string[] = [];
    for (const segment of rel.split("/")) {
      if (GLOB_CHARS.test(segment)) break;
      literal.push(segment);
    }
    const folder = literal.join("/") || ".";
    if (posix.matchesGlob(posix.join(folder, kind.probe), rel)) return { folder, covered: true };
  }
  const probe = `${kind.folder}/${kind.probe}`;
  return coveredBy(patterns, probe, baseDir)
    ? { folder: kind.folder, covered: true }
    : { folder: kind.folder, covered: false, pattern: kind.pattern };
}

/** A blank workflow: start, one agent step, end. The agent is the first configured one, else a role validation names. */
export function blankWorkflow(workflowId: string, name: string, agentId: string | undefined): string {
  const agent = agentId !== undefined ? `{ id: ${JSON.stringify(agentId)} }` : "{ role: builder }";
  return [
    `id: ${workflowId}`,
    `name: ${JSON.stringify(name)}`,
    `version: "${NEW_BASE_VERSION}"`,
    "start: start",
    "nodes:",
    "  start: { type: start }",
    "  work:",
    "    type: agent",
    '    name: "Do the work"',
    `    agent: ${agent}`,
    '    prompt: "Describe what this step should do."',
    "  done: { type: end, outcome: success }",
    "edges:",
    "  - { from: start, to: work }",
    "  - { from: work, to: done }",
    "",
  ].join("\n");
}

/** A copy of a workflow under a new id and name, comments and all, at the version a publish counts up to 1 from. */
export function copyWorkflow(text: string, workflowId: string, name: string): string {
  const document = parseDocument(text);
  if (document.errors.length) invalid("The workflow to copy does not parse.");
  document.set("id", workflowId);
  document.set("name", name);
  document.set("version", NEW_BASE_VERSION);
  return document.toString();
}

/**
 * A recorded definition written out as a new workflow's file (#2446). A record holds every default
 * filled in; the file leaves out what a load fills in the same way, so it reads as written by hand.
 * What it loads as is checked against the record, so nothing the run had is lost on the way.
 */
export function workflowText(recorded: WorkflowDefinition, workflowId: string, name: string): string {
  const { id: _id, name: _name, version: _version, start, nodes, edges, ...rest } = recorded;
  const head = { id: workflowId, name, version: NEW_BASE_VERSION };
  const text = stringify(
    {
      ...head,
      ...Object.fromEntries(Object.entries(rest).filter(([, value]) => !isDeepStrictEqual(value, {}))),
      start,
      nodes: plainNodes(nodes),
      edges,
    },
    { lineWidth: 0, aliasDuplicateObjects: false },
  );
  if (!isDeepStrictEqual(jsonOf(parseWorkflow(text)), jsonOf({ ...recorded, ...head })))
    throw new OrreryError(
      "INTERNAL",
      "The recorded graph could not be written as a workflow file without changing it.",
    );
  return text;
}

const jsonOf = (value: unknown): unknown => JSON.parse(JSON.stringify(value));

/** Nodes without the fields a load fills in by itself, nested graphs included. */
function plainNodes(nodes: Record<string, NodeDef>): Record<string, unknown> {
  return Object.fromEntries(Object.entries(nodes).map(([id, node]) => [id, plainNode(node)]));
}

function plainNode(node: NodeDef): Record<string, unknown> {
  const nested = <T>(ref: T): T =>
    ref && typeof ref === "object" && "graph" in ref
      ? { ...ref, graph: { ...(ref.graph as WorkflowGraph), nodes: plainNodes((ref.graph as WorkflowGraph).nodes) } }
      : ref;
  const plain = structuredClone(node) as NodeDef & Record<string, unknown>;
  if (plain.type === "loop") plain.body = nested(plain.body);
  if (plain.type === "parallel") {
    for (const [key, ref] of Object.entries(plain.branches ?? {})) plain.branches![key] = nested(ref);
    if (plain.forEach?.body) plain.forEach.body = nested(plain.forEach.body);
  }
  const whole = jsonOf(NodeDefSchema.parse(plain));
  const same = () => {
    const read = NodeDefSchema.safeParse(plain);
    return read.success && isDeepStrictEqual(jsonOf(read.data), whole);
  };
  const trim = (value: Record<string, unknown>) => {
    for (const [key, was] of Object.entries(value)) {
      if (!Array.isArray(value)) {
        delete value[key];
        if (same()) continue;
        value[key] = was;
      }
      // A nested graph's own nodes were trimmed above.
      if (key !== "graph" && was && typeof was === "object") trim(was as Record<string, unknown>);
    }
  };
  trim(plain);
  // Taking a key out and putting it back moved it last; the record's order is the readable one.
  return inOrderOf(node, plain) as Record<string, unknown>;
}

/** `value` with each object's keys in the order `like` has them. */
function inOrderOf(like: unknown, value: unknown): unknown {
  if (!isRecord(like) || !isRecord(value)) return value;
  if (Array.isArray(value)) return value.map((item, index) => inOrderOf(like[index], item));
  return Object.fromEntries(
    Object.keys(like)
      .filter((key) => key in value)
      .map((key) => [key, inOrderOf(like[key], value[key])]),
  );
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null;

/**
 * The nodes of `workflow` that may run `target` (#1378): `uses` name it - a `subworkflow` step,
 * or a loop or parallel body or branch, in inline graphs too; `dynamic` choose a workflow per
 * item at run time (`forEach.workflow`, an expression), so they may name it and cannot be ruled
 * out, unless the expression is a quoted string literal.
 */
export function workflowRefs(
  workflow: WorkflowDefinition,
  target: string,
  edits?: RefEdit[],
): { uses: string[]; dynamic: string[] } {
  const uses: string[] = [];
  const dynamic: string[] = [];
  const walk = (graph: WorkflowGraph, prefix: string, yamlPath: (string | number)[]) => {
    for (const [id, node] of Object.entries<NodeDef>(graph.nodes)) {
      const at = prefix ? `${prefix}::${id}` : id;
      const here = [...yamlPath, "nodes", id];
      // An inline graph is addressed as the engine names it: `parent::node`, `parent::node::branch`.
      const ref = (value: unknown, path: (string | number)[], branch?: string) => {
        if (!value || typeof value !== "object") return false;
        if ("workflow" in value) {
          if (value.workflow !== target) return false;
          edits?.push({ node: at, path: [...path, "workflow"] });
          return true;
        }
        if ("graph" in value) walk(value.graph as WorkflowGraph, branch ? `${at}::${branch}` : at, [...path, "graph"]);
        return false;
      };
      let hit = false;
      if (node.type === "subworkflow") {
        hit = node.workflow === target;
        if (hit) edits?.push({ node: at, path: [...here, "workflow"] });
      } else if (node.type === "loop") hit = ref(node.body, [...here, "body"]);
      else if (node.type === "parallel") {
        for (const [key, branch] of Object.entries(node.branches ?? {}))
          hit = ref(branch, [...here, "branches", key], key) || hit;
        if (node.forEach) {
          hit = ref(node.forEach.body, [...here, "forEach", "body"]) || hit;
          const chosen = node.forEach.workflow;
          if (chosen !== undefined) {
            // No backslash: the expression lexer decodes escapes, so only a plain literal is decided here.
            const literal = /^\s*(['"])([^'"\\]*)\1\s*$/.exec(chosen);
            // Recorded whether or not the node also names the target elsewhere: a rename that
            // rewrote the known reference would otherwise leave this choice behind.
            if (!literal) dynamic.push(at);
            else if (literal[2] === target) {
              hit = true;
              edits?.push({ node: at, path: [...here, "forEach", "workflow"], quote: literal[1]! });
            }
          }
        }
      }
      if (hit) uses.push(at);
    }
  };
  walk(workflow, "", []);
  return { uses, dynamic };
}

/** Where one reference to a workflow sits in its file, for a rename to rewrite (#1378). */
export interface RefEdit {
  node: string;
  path: (string | number)[];
  /** Set on a quoted `forEach.workflow` literal: the quote it is written with. */
  quote?: string;
}

/**
 * `text` with each reference rewritten to `newId` and the version counted up, comments kept.
 * Refused unless the result parses and names `newId` exactly where `text` named the old id.
 */
export function rewriteRefs(text: string, oldId: string, newId: string, path: string): string {
  const before = parseWorkflow(text, path);
  const already: RefEdit[] = [];
  workflowRefs(before, newId, already);
  const edits: RefEdit[] = [];
  workflowRefs(before, oldId, edits);
  const document = parseDocument(text);
  if (document.errors.length) invalid(`${path} does not parse.`);
  for (const edit of edits) {
    // An alias would rewrite every place sharing that node; refuse rather than guess.
    if (isAlias(document.getIn(edit.path, true)))
      invalid(`${path} refers to '${oldId}' through a YAML alias at step ${edit.node}. Change it by hand first.`);
    document.setIn(edit.path, edit.quote ? `${edit.quote}${newId}${edit.quote}` : newId);
  }
  document.set("version", nextWorkflowVersion(before.version));
  const next = document.toString();
  const after = parseWorkflow(next, path);
  // Field by field: every rewritten path names the new id now, no field names the old one, and
  // the fields naming the new id are exactly the ones that did before plus the rewritten ones.
  const reparsed = parseDocument(next);
  const left: RefEdit[] = [];
  const named: RefEdit[] = [];
  workflowRefs(after, oldId, left);
  workflowRefs(after, newId, named);
  if (
    left.length ||
    named.length !== already.length + edits.length ||
    edits.some((edit) => reparsed.getIn(edit.path) !== (edit.quote ? `${edit.quote}${newId}${edit.quote}` : newId))
  )
    invalid(`Could not rewrite the references to '${oldId}' in ${path}. Change them by hand first.`);
  return next;
}

function renamable(workflowId: string, review: WorkflowRenameResult): void {
  const chosen = review.unchecked.filter((entry) => entry.startsWith("workflow:"));
  const unparsed = review.unchecked.filter((entry) => !entry.startsWith("workflow:"));
  if (chosen.length)
    invalid(
      `Could not rule out a use of '${workflowId}' by ${chosen.map(useLabel).join(", ")}, which ${chosen.length === 1 ? "chooses its workflow" : "choose their workflows"} at run time, so it cannot be updated. Change ${chosen.length === 1 ? "it" : "them"} first, then rename.`,
    );
  if (unparsed.length)
    invalid(
      `Could not check ${unparsed.join(", ")} for uses of this workflow, because ${unparsed.length === 1 ? "it does" : "they do"} not parse. Repair ${unparsed.length === 1 ? "it" : "them"} first, then rename.`,
    );
  if (review.drafts)
    invalid(
      `${review.drafts === 1 ? "An unpublished draft" : `${review.drafts} unpublished drafts`} of this workflow exist${review.drafts === 1 ? "s" : ""}. Publish or discard ${review.drafts === 1 ? "it" : "them"} first.`,
    );
}

function deletable(workflowId: string, review: WorkflowDeleteResult): void {
  const uses = review.usedBy.filter((use) => !use.startsWith("file:"));
  const files = review.usedBy.filter((use) => use.startsWith("file:")).map((use) => use.slice(5));
  if (files.length)
    invalid(
      `Another file also registers the workflow '${workflowId}' (${files.join(", ")}). Remove the duplicate by hand first.`,
    );
  if (uses.length)
    invalid(
      `The workflow '${workflowId}' is used by ${uses.map(useLabel).join(", ")}. Point ${uses.length === 1 ? "it" : "them"} at another workflow first, then delete it.`,
    );
  const chosen = review.unchecked.filter((entry) => entry.startsWith("workflow:"));
  const unparsed = review.unchecked.filter((entry) => !entry.startsWith("workflow:"));
  if (chosen.length)
    invalid(
      `Could not rule out a use of '${workflowId}' by ${chosen.map(useLabel).join(", ")}, which ${chosen.length === 1 ? "chooses its workflow" : "choose their workflows"} at run time. Change ${chosen.length === 1 ? "it" : "them"} first, then delete it.`,
    );
  if (unparsed.length)
    invalid(
      `Could not check ${unparsed.join(", ")} for uses of this workflow, because ${unparsed.length === 1 ? "it does" : "they do"} not parse. Repair ${unparsed.length === 1 ? "it" : "them"} first, then delete it.`,
    );
  if (review.drafts)
    invalid(
      `${review.drafts === 1 ? "An unpublished draft" : `${review.drafts} unpublished drafts`} of this workflow exist${review.drafts === 1 ? "s" : ""}. Publish or discard ${review.drafts === 1 ? "it" : "them"} first.`,
    );
}

function useLabel(use: string): string {
  if (use.startsWith("setting:")) return `the ${use.slice(8)} setting`;
  if (use.startsWith("workflow:")) {
    const [, id, ...node] = use.split(":");
    return `step ${node.join(":")} of ${id}`;
  }
  return use;
}
