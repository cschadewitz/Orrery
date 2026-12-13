/**
 * Copy workflows from this computer's workspace to a managed server (#1235), Node-only like
 * `server-repository`.
 *
 * `workflowCatalog` reads the workflows and prompt templates a workspace's config loads, as its
 * daemon loads them (the config's `workflows:` and `templates:` patterns, the last file with an
 * id winning), with what each workflow uses: the templates its agent steps name (and the
 * partials those include), and the other workflows it runs.
 *
 * `copyWorkflowFiles` puts chosen files on the server under `copied/` in the server root, each
 * at a name made from its id and the start of its sha256, so a copy never replaces a different
 * file: one already there is used only if it has exactly the same bytes. The files do nothing
 * there until the server's config lists them; that is a reviewed config edit, not this.
 *
 * Hook definitions stay on the daemon whose owner wrote and trusted them, and a server runs its own
 * (#1947). So a workflow is offered and copied only once its exact bytes are shown to be a valid,
 * hook-free workflow (`classifyWorkflowForCopy`); anything else, a file that does not parse or that
 * cannot be classified included, is neither offered nor copied. Templates are not workflows and
 * are not classified so.
 *
 * Behind the experimental `tailnet-hosts` flag: nothing calls it while the flag is off.
 */
import { constants } from "node:fs";
import { chmod, mkdtemp, open, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import {
  expandPatterns,
  parseFrontMatter,
  parseOrreryConfig,
  parsePromptTemplate,
  parseWorkflow,
  parseWorkflowDocument,
  sha256,
  templateReferences,
} from "@orrery/core";
import type { WorkflowDefinition } from "@orrery/core";
import type { HostWorkflowsView, HostWorkflowTemplateView } from "./host-config-plans.js";
import { CourierRefused, dropCourier, pushCourier, type CourierTransport } from "./server-courier.js";
import { SERVER_ROOT_FROM_HOME } from "./server-repository.js";

/**
 * The fixed code a workflow is refused with when its bytes are not shown to be a valid, hook-free
 * workflow (#1947): it declares hooks, or it could not be classified at all.
 */
export const WORKFLOW_NOT_HOOK_FREE = "WORKFLOW_NOT_HOOK_FREE";

/** Thrown when files cannot be copied; nothing on the server changed unless it says so. */
export class WorkflowCopyRefused extends Error {
  override readonly name = "WorkflowCopyRefused";
  constructor(
    message: string,
    /** A fixed code, when the refusal has one. */
    readonly code?: typeof WORKFLOW_NOT_HOOK_FREE,
  ) {
    super(message);
  }
}

/** The most bytes one workflow or template file may have to be offered. */
const FILE_LIMIT = 1 << 20;
const ROOT = /^\/[A-Za-z0-9._/-]{1,400}$/;
const SHA256 = /^[0-9a-f]{64}$/;
const WORKFLOW_ID = /^[a-z0-9][a-z0-9-]{0,127}$/;
/** Where copies go under the server root. */
export const COPIED_WORKFLOWS = "copied/workflows";
export const COPIED_TEMPLATES = "copied/templates";
const COMMAND_TIMEOUT_MS = 60_000;

/** One workflow the workspace loads. */
export interface CatalogWorkflow {
  id: string;
  name: string;
  version: string;
  /** The file on this computer. */
  file: string;
  sha256: string;
  /** Every template it needs: the ones its steps name, and the partials those include. */
  templates: string[];
  /** The other workflows it runs by id. */
  workflows: string[];
}

/** One prompt template the workspace loads. */
export interface CatalogTemplate {
  id: string;
  file: string;
  sha256: string;
  /** False when its id comes from its file name: a copy elsewhere would have another id. */
  idInFile: boolean;
}

export interface WorkflowCatalog {
  workflows: CatalogWorkflow[];
  templates: CatalogTemplate[];
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

/**
 * What a workflow definition uses. Agent steps and agent decisions name templates; a
 * `subworkflow` node and a loop or parallel body (`{ workflow }`) name workflows. An expression
 * (`=…`) is decided at run time and is not listed. Vars, inputs and meta are data, not steps.
 */
function uses(definition: unknown): { templates: Set<string>; workflows: Set<string> } {
  const templates = new Set<string>();
  const workflows = new Set<string>();
  const literal = (value: unknown): value is string => typeof value === "string" && !value.startsWith("=");
  const walk = (value: unknown): void => {
    if (Array.isArray(value)) return value.forEach(walk);
    if (!isRecord(value)) return;
    if ((value.type === "agent" || value.kind === "agent") && literal(value.template)) templates.add(value.template);
    if (value.type === "subworkflow" && literal(value.workflow)) workflows.add(value.workflow);
    const keys = Object.keys(value);
    if (keys.length === 1 && keys[0] === "workflow" && literal(value.workflow)) workflows.add(value.workflow);
    for (const [key, child] of Object.entries(value))
      if (key !== "vars" && key !== "inputs" && key !== "meta" && key !== "inputSchema") walk(child);
  };
  walk(definition);
  return { templates, workflows };
}

/** What `classifyWorkflowForCopy` made of a workflow file's bytes. */
export type WorkflowCopyClass =
  { kind: "hook-free"; definition: WorkflowDefinition } | { kind: "refused"; code: typeof WORKFLOW_NOT_HOOK_FREE };

const NOT_HOOK_FREE: WorkflowCopyClass = { kind: "refused", code: WORKFLOW_NOT_HOOK_FREE };

/**
 * Whether any object in a parsed document has a `hooks` key: the workflow, every node (inline
 * graphs' too) and everything else, so a key the schema would drop or a node it would reject is
 * still seen. Data that merely names `hooks` as a key counts too: this errs toward refusing.
 */
function mentionsHooks(document: unknown): boolean {
  const seen = new Set<object>();
  const walk = (value: unknown): boolean => {
    if (!value || typeof value !== "object" || seen.has(value)) return false;
    seen.add(value);
    if (Array.isArray(value)) return value.some(walk);
    return Object.entries(value).some(([key, child]) => key === "hooks" || walk(child));
  };
  return walk(document);
}

/**
 * Whether a workflow file's exact bytes may be copied to a managed server (#1947), failing
 * closed. Only bytes that are UTF-8, parse as YAML (as the server reads a copied `.yaml`), are
 * valid against the workflow schema, and have no hooks anywhere (no `hooks` key in the document,
 * none on the workflow or any node, no `capabilities: { hooks: true }` marker) are `hook-free`.
 * Anything else, a validator that throws included, is `refused` with the one fixed code: what any
 * validator said is never used to decide that a file has no hooks.
 */
export function classifyWorkflowForCopy(bytes: Uint8Array): WorkflowCopyClass {
  try {
    const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    if (mentionsHooks(parseWorkflowDocument(text))) return NOT_HOOK_FREE;
    const definition = parseWorkflow(text);
    if (
      !isRecord(definition) ||
      !isRecord(definition.nodes) ||
      definition.capabilities?.hooks !== undefined ||
      definition.hooks !== undefined ||
      Object.values(definition.nodes).some((node) => !isRecord(node) || node.hooks !== undefined)
    )
      return NOT_HOOK_FREE;
    return { kind: "hook-free", definition };
  } catch {
    return NOT_HOOK_FREE;
  }
}

/** A source's bytes, its text and the sha256 of its bytes, read once (see `readSource`). */
async function readBounded(file: string): Promise<{ bytes: Buffer; text: string; digest: string } | undefined> {
  const bytes = await readSource(file);
  return bytes === undefined ? undefined : { bytes, text: bytes.toString("utf8"), digest: sha256(bytes) };
}

/**
 * The workflows and templates the workspace whose config is `configPath` (parsed as `parsed`)
 * loads. A file that does not parse is left out, as its daemon would not load it either.
 */
export async function workflowCatalog(configPath: string, parsed: unknown): Promise<WorkflowCatalog> {
  let config;
  try {
    config = parseOrreryConfig(parsed ?? {});
  } catch {
    throw new WorkflowCopyRefused("This computer's workspace config is not valid, so its workflows cannot be read.");
  }
  const base = dirname(configPath);
  const templates = new Map<string, CatalogTemplate & { partials: string[] }>();
  for (const file of await expandPatterns(config.templates, base)) {
    const read = await readBounded(file);
    if (read === undefined) continue;
    const { text, digest } = read;
    try {
      const template = parsePromptTemplate(text, file);
      templates.set(template.id, {
        id: template.id,
        file,
        sha256: digest,
        idInFile: typeof parseFrontMatter(text).data.id === "string",
        partials: templateReferences(template.body),
      });
    } catch {
      // Not a template its daemon would load.
    }
  }
  const workflows = new Map<string, CatalogWorkflow>();
  for (const file of await expandPatterns(config.workflows, base)) {
    const read = await readBounded(file);
    if (read === undefined) continue;
    const { bytes, digest } = read;
    // Offered only as what the copy will send (#1947): bytes shown to be a valid, hook-free workflow.
    const classified = classifyWorkflowForCopy(bytes);
    if (classified.kind !== "hook-free") continue;
    const { definition } = classified;
    if (!WORKFLOW_ID.test(definition.id)) continue;
    const used = uses(definition);
    // The partials the named templates include, and theirs, as far as this workspace has them.
    const needed = [...used.templates];
    for (let i = 0; i < needed.length; i++)
      for (const partial of templates.get(needed[i]!)?.partials ?? [])
        if (!needed.includes(partial)) needed.push(partial);
    used.workflows.delete(definition.id);
    workflows.set(definition.id, {
      id: definition.id,
      name: definition.name,
      version: definition.version,
      file,
      sha256: digest,
      templates: needed,
      workflows: [...used.workflows].sort(),
    });
  }
  return {
    workflows: [...workflows.values()].sort((a, b) => a.id.localeCompare(b.id)),
    templates: [...templates.values()]
      .map(({ partials: _partials, ...template }) => template)
      .sort((a, b) => a.id.localeCompare(b.id)),
  };
}

/** A template id as one file-name word: anything else becomes `_`. */
const fileWord = (id: string) => id.replace(/[^A-Za-z0-9_-]/g, "_").slice(0, 96);

/** Where a copy of a workflow goes on the server: by its id and the start of its sha256. */
export function copiedWorkflowPath(root: string, id: string, digest: string): string {
  if (!ROOT.test(root) || root.split("/").includes("..")) throw new WorkflowCopyRefused("Unusable server root");
  if (!WORKFLOW_ID.test(id) || !SHA256.test(digest)) throw new WorkflowCopyRefused("Unusable workflow");
  return `${root}/${COPIED_WORKFLOWS}/${id}.${digest.slice(0, 16)}.yaml`;
}

/** Where a copy of a template goes on the server: by its id and the start of its sha256. */
export function copiedTemplatePath(root: string, id: string, digest: string): string {
  if (!ROOT.test(root) || root.split("/").includes("..")) throw new WorkflowCopyRefused("Unusable server root");
  if (!id || !SHA256.test(digest)) throw new WorkflowCopyRefused("Unusable template");
  return `${root}/${COPIED_TEMPLATES}/${fileWord(id)}.${digest.slice(0, 16)}.md`;
}

/**
 * The server's templates as `templates.get` lists them: id to the sha256 of its text, or null
 * when it withholds the text or has two under that id.
 */
export function serverTemplateDigests(
  assets: readonly { id: string; source: { state: "available"; text: string } | { state: "withheld" } }[],
): Map<string, string | null> {
  const found = new Map<string, string | null>();
  for (const asset of assets)
    found.set(
      asset.id,
      found.has(asset.id) || asset.source.state !== "available" ? null : sha256(Buffer.from(asset.source.text, "utf8")),
    );
  return found;
}

/**
 * This computer's workflows (`catalog`) as offered to a server whose daemon registers
 * `serverWorkflows` and lists `serverTemplates` (see `serverTemplateDigests`; undefined when it
 * would not list them), with copies under `root`. Changes nothing.
 */
export function workflowOffers(
  catalog: WorkflowCatalog,
  serverWorkflows: ReadonlySet<string>,
  serverTemplates: ReadonlyMap<string, string | null> | undefined,
  root: string,
): HostWorkflowsView {
  const templates = new Map(catalog.templates.map((template) => [template.id, template]));
  const workflows = new Map(catalog.workflows.map((workflow) => [workflow.id, workflow]));
  return {
    root,
    workflows: catalog.workflows.map((workflow) => ({
      id: workflow.id,
      name: workflow.name,
      version: workflow.version,
      sha256: workflow.sha256,
      path: copiedWorkflowPath(root, workflow.id, workflow.sha256),
      onServer: serverWorkflows.has(workflow.id),
      templates: workflow.templates.map((id): HostWorkflowTemplateView => {
        const here = templates.get(id);
        if (serverTemplates === undefined) return { id, state: "unreadable" };
        const there = serverTemplates.get(id);
        if (there === null) return { id, state: "unreadable" };
        if (there !== undefined) return { id, state: !here ? "server" : here.sha256 === there ? "same" : "different" };
        if (!here) return { id, state: "missing" };
        if (!here.idInFile) return { id, state: "unnamed" };
        return { id, state: "copy", path: copiedTemplatePath(root, id, here.sha256) };
      }),
      workflows: workflow.workflows.map((id) => {
        const here = workflows.get(id);
        return {
          id,
          onServer: serverWorkflows.has(id),
          ...(here ? { path: copiedWorkflowPath(root, id, here.sha256) } : {}),
        };
      }),
    })),
  };
}

/** The server root this setup made, or a refusal. Changes nothing. */
export async function serverRoot(transport: CourierTransport): Promise<string> {
  const located = await transport.exec(["realpath", "-e", "--", SERVER_ROOT_FROM_HOME], COMMAND_TIMEOUT_MS);
  const root = located.stdout.trim();
  if (located.code !== 0 || !ROOT.test(root) || root.split("/").includes(".."))
    throw new WorkflowCopyRefused("This machine is not an Orrery server yet: set it up first.");
  return root;
}

/** One file to put on the server: this computer's file, its sha256, and where it goes there. */
export interface WorkflowFileCopy {
  file: string;
  sha256: string;
  dest: string;
}

/** What a copy came to: the `dest`s that hold exactly their files' bytes now, and the ones that do not, with why. */
export interface WorkflowCopyResult {
  installed: string[];
  notInstalled: { dest: string; reason: string }[];
}

const INCOMING = /^\.incoming\.[A-Za-z0-9]{8}$/;
const COPY_NAME = /^[A-Za-z0-9_-]{1,128}\.[0-9a-f]{16}\.(?:yaml|md)$/;

/**
 * A source file's bytes, read once through one descriptor and never more than the limit: a
 * regular file only. Undefined for anything else, or one larger than the limit.
 */
async function readSource(file: string): Promise<Buffer | undefined> {
  const handle = await open(file, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0)).catch(() => undefined);
  if (!handle) return undefined;
  try {
    if (!(await handle.stat()).isFile()) return undefined;
    const buffer = Buffer.alloc(FILE_LIMIT + 1);
    let length = 0;
    for (;;) {
      const { bytesRead } = await handle.read(buffer, length, buffer.length - length, null);
      if (bytesRead === 0) break;
      length += bytesRead;
      if (length > FILE_LIMIT) return undefined;
    }
    return buffer.subarray(0, length);
  } finally {
    await handle.close();
  }
}

/**
 * Put `files` on the server at their `dest`s under `copied/` in the server root.
 *
 * Every source is read once, here, into a bounded buffer, and its digest checked from that
 * buffer before anything is sent; a changed or unreadable source refuses the whole copy with no
 * byte sent. What is sent is exactly those checked bytes, staged in a private directory of this
 * computer's (0700, files 0600), never the source path opened again.
 *
 * On the server a `dest` already there is kept only if it is a regular file (not a link, a
 * directory or anything else) with exactly those bytes; anything else there is refused and never
 * overwritten. A new file lands under a temporary name in its directory, is checked there (the copy succeeded,
 * its size and digest match, a regular file), and only then moves into place
 * if nothing is at `dest` by then (`mv -n`), then is checked again; the temporary name is removed
 * on every path. Once
 * bytes are on their way, a file that cannot be installed does not stop the others: the result
 * says which `dest`s were installed and which were not, and why.
 */
export async function copyWorkflowFiles(
  transport: CourierTransport,
  files: readonly WorkflowFileCopy[],
): Promise<WorkflowCopyResult> {
  // Everything here, before any command reaches the server.
  const checked: { file: WorkflowFileCopy; bytes: Buffer; name: string }[] = [];
  for (const file of files) {
    const name = basename(file.dest);
    const dir = dirname(file.dest);
    // A workflow goes to `copied/workflows` as `.yaml`, a template to `copied/templates` as `.md`;
    // which one a file is decides how it is checked, so nothing else is a place to copy to.
    const kind =
      dir.endsWith(`/${COPIED_WORKFLOWS}`) && name.endsWith(".yaml")
        ? "workflow"
        : dir.endsWith(`/${COPIED_TEMPLATES}`) && name.endsWith(".md")
          ? "template"
          : undefined;
    if (
      kind === undefined ||
      !COPY_NAME.test(name) ||
      !SHA256.test(file.sha256) ||
      !name.includes(file.sha256.slice(0, 16))
    )
      throw new WorkflowCopyRefused(`${file.dest} is not a place Orrery copies workflows to. Nothing was copied.`);
    const bytes = await readSource(file.file);
    if (bytes === undefined || sha256(bytes) !== file.sha256)
      throw new WorkflowCopyRefused(`${file.file} changed on this computer since it was listed. Nothing was copied.`);
    // On the exact bytes that would be sent, whatever the catalog offered (#1947): only a valid,
    // hook-free workflow goes, and nothing goes before every workflow has been shown to be one.
    if (kind === "workflow" && classifyWorkflowForCopy(bytes).kind !== "hook-free")
      throw new WorkflowCopyRefused(
        `${file.file} is not a workflow shown to have no hooks; hooks stay on this computer's daemon and a server runs its own. Nothing was copied.`,
        WORKFLOW_NOT_HOOK_FREE,
      );
    checked.push({ file, bytes, name });
  }
  if (new Set(checked.map((entry) => entry.name)).size !== checked.length)
    throw new WorkflowCopyRefused("Two files would be copied to the same place. Nothing was copied.");

  const root = await serverRoot(transport);
  const dirs = [`${root}/${COPIED_WORKFLOWS}`, `${root}/${COPIED_TEMPLATES}`];
  for (const { file } of checked)
    if (!dirs.includes(dirname(file.dest)))
      throw new WorkflowCopyRefused(`${file.dest} is not a place Orrery copies workflows to. Nothing was copied.`);
  if ((await transport.exec(["mkdir", "-p", "--", ...dirs], COMMAND_TIMEOUT_MS)).code !== 0)
    throw new WorkflowCopyRefused("Could not make the copied workflow directories on the server.");
  // Both must be the server root's own directories, not links elsewhere, before anything lands there.
  for (const dir of dirs)
    if ((await transport.exec(["realpath", "-e", "--", dir], COMMAND_TIMEOUT_MS)).stdout.trim() !== dir)
      throw new WorkflowCopyRefused(
        `${dir} on the server is not a directory of the Orrery server's own. Nothing was copied.`,
      );
  const exec = (command: readonly string[]) => transport.exec(command, COMMAND_TIMEOUT_MS);
  /** `absent`, `same` (a regular file, not a link, with these bytes), or `other`. */
  const state = async (dest: string, digest: string): Promise<"absent" | "same" | "other"> => {
    if ((await exec(["test", "-L", dest])).code === 0) return "other";
    if ((await exec(["test", "-e", dest])).code !== 0) return "absent";
    if ((await exec(["test", "-f", dest])).code !== 0) return "other";
    const sums = await exec(["sha256sum", "--", dest]);
    const found = sums.code === 0 ? /^([0-9a-f]{64}) /.exec(sums.stdout)?.[1] : undefined;
    // Checked again after reading: still a regular file and not a link.
    if ((await exec(["test", "-L", dest])).code === 0 || (await exec(["test", "-f", dest])).code !== 0) return "other";
    return found === digest ? "same" : "other";
  };
  const elsewhere = (dest: string) => `${dest} on the server is not exactly this file. Nothing was overwritten.`;

  const installed: string[] = [];
  const missing: typeof checked = [];
  for (const entry of checked) {
    const found = await state(entry.file.dest, entry.file.sha256);
    if (found === "other") throw new WorkflowCopyRefused(`${elsewhere(entry.file.dest)} Nothing was copied.`);
    if (found === "same") installed.push(entry.file.dest);
    else missing.push(entry);
  }
  const notInstalled: WorkflowCopyResult["notInstalled"] = [];
  if (missing.length) {
    const stage = await mkdtemp(join(tmpdir(), "orrery-workflow-copy-"));
    try {
      await chmod(stage, 0o700);
      const staged = [];
      for (const entry of missing) {
        const path = join(stage, entry.name);
        await writeFile(path, entry.bytes, { mode: 0o600, flag: "wx" });
        staged.push({ name: entry.name, path, sha256: entry.file.sha256, size: entry.bytes.length });
      }
      const scratch = await pushCourier(transport, { version: "workflows", files: staged }).catch((error: unknown) => {
        throw error instanceof CourierRefused ? new WorkflowCopyRefused(error.message) : error;
      });
      try {
        for (const entry of missing) {
          const dest = entry.file.dest;
          const made = await exec(["mktemp", "-p", dirname(dest), ".incoming.XXXXXXXX"]);
          const incoming = made.stdout.trim();
          if (made.code !== 0 || dirname(incoming) !== dirname(dest) || !INCOMING.test(basename(incoming))) {
            notInstalled.push({ dest, reason: "the server could not make a temporary file beside it" });
            continue;
          }
          try {
            // Published only once the incoming file is exactly these bytes: a failed or short
            // copy never reaches `dest`.
            const copied = await exec(["cp", "--", `${scratch.path}/${entry.name}`, incoming]);
            if (copied.code !== 0) {
              notInstalled.push({ dest, reason: "the server could not copy it into place" });
              continue;
            }
            const size = await exec(["stat", "-c", "%s", "--", incoming]);
            if (
              size.code !== 0 ||
              size.stdout.trim() !== String(entry.bytes.length) ||
              (await state(incoming, entry.file.sha256)) !== "same"
            ) {
              notInstalled.push({ dest, reason: "it did not arrive intact on the server" });
              continue;
            }
            // `-n`: never replaces anything that appeared at `dest`, a link included.
            await exec(["mv", "-n", "--", incoming, dest]);
            if ((await state(dest, entry.file.sha256)) === "same") installed.push(dest);
            else notInstalled.push({ dest, reason: "something else is there now; it was not overwritten" });
          } finally {
            // Whatever `mv` did not consume, on every path.
            await exec(["rm", "-f", "--", incoming]);
          }
        }
      } finally {
        await dropCourier(transport, scratch);
      }
    } finally {
      await rm(stage, { recursive: true, force: true });
    }
  }
  return { installed, notInstalled };
}
