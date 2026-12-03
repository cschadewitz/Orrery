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
 * Behind the incubating `tailnet-hosts` flag: nothing calls it while the flag is off.
 */
import { readFile, stat } from "node:fs/promises";
import { basename, dirname } from "node:path";
import {
  expandPatterns,
  parseFrontMatter,
  parseOrcaConfig,
  parsePromptTemplate,
  parseWorkflow,
  sha256,
  templateReferences,
} from "@orca/core";
import { CourierRefused, dropCourier, pushCourier, type CourierTransport } from "./server-courier.js";
import { SERVER_ROOT_FROM_HOME } from "./server-repository.js";

/** Thrown when files cannot be copied; nothing on the server changed unless it says so. */
export class WorkflowCopyRefused extends Error {
  override readonly name = "WorkflowCopyRefused";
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

async function readBounded(file: string): Promise<string | undefined> {
  const info = await stat(file).catch(() => undefined);
  if (!info?.isFile() || info.size > FILE_LIMIT) return undefined;
  return readFile(file, "utf8");
}

/**
 * The workflows and templates the workspace whose config is `configPath` (parsed as `parsed`)
 * loads. A file that does not parse is left out, as its daemon would not load it either.
 */
export async function workflowCatalog(configPath: string, parsed: unknown): Promise<WorkflowCatalog> {
  let config;
  try {
    config = parseOrcaConfig(parsed ?? {});
  } catch {
    throw new WorkflowCopyRefused("This computer's workspace config is not valid, so its workflows cannot be read.");
  }
  const base = dirname(configPath);
  const templates = new Map<string, CatalogTemplate & { partials: string[] }>();
  for (const file of await expandPatterns(config.templates, base)) {
    const text = await readBounded(file);
    if (text === undefined) continue;
    try {
      const template = parsePromptTemplate(text, file);
      templates.set(template.id, {
        id: template.id,
        file,
        sha256: sha256(text),
        idInFile: typeof parseFrontMatter(text).data.id === "string",
        partials: templateReferences(template.body),
      });
    } catch {
      // Not a template its daemon would load.
    }
  }
  const workflows = new Map<string, CatalogWorkflow>();
  for (const file of await expandPatterns(config.workflows, base)) {
    const text = await readBounded(file);
    if (text === undefined) continue;
    let definition;
    try {
      definition = parseWorkflow(text, file);
    } catch {
      continue;
    }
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
      sha256: sha256(text),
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

/** The server root this setup made, or a refusal. Changes nothing. */
export async function serverRoot(transport: CourierTransport): Promise<string> {
  const located = await transport.exec(["realpath", "-e", "--", SERVER_ROOT_FROM_HOME], COMMAND_TIMEOUT_MS);
  const root = located.stdout.trim();
  if (located.code !== 0 || !ROOT.test(root) || root.split("/").includes(".."))
    throw new WorkflowCopyRefused("This machine is not an ORCA server yet: set it up first.");
  return root;
}

/** One file to put on the server: this computer's file, its sha256, and where it goes there. */
export interface WorkflowFileCopy {
  file: string;
  sha256: string;
  dest: string;
}

const COPY_NAME = /^[A-Za-z0-9_-]{1,128}\.[0-9a-f]{16}\.(?:yaml|md)$/;

/**
 * Put `files` on the server at their `dest`s under `copied/` in the server root. A file whose
 * bytes here no longer hash to its `sha256` is refused before anything is sent. A `dest` that
 * is already there is kept if it has exactly those bytes, and refused otherwise: nothing is
 * overwritten. Returns the `dest`s, all of which then hold exactly their files' bytes.
 */
export async function copyWorkflowFiles(
  transport: CourierTransport,
  files: readonly WorkflowFileCopy[],
): Promise<string[]> {
  const root = await serverRoot(transport);
  const dirs = [`${root}/${COPIED_WORKFLOWS}`, `${root}/${COPIED_TEMPLATES}`];
  for (const file of files) {
    const dir = dirname(file.dest);
    const name = basename(file.dest);
    if (
      !dirs.includes(dir) ||
      !COPY_NAME.test(name) ||
      !SHA256.test(file.sha256) ||
      !name.includes(file.sha256.slice(0, 16))
    )
      throw new WorkflowCopyRefused(`${file.dest} is not a place ORCA copies workflows to. Nothing was copied.`);
    const text = await readBounded(file.file);
    if (text === undefined || sha256(text) !== file.sha256)
      throw new WorkflowCopyRefused(`${file.file} changed on this computer since it was listed. Nothing was copied.`);
  }
  if (new Set(files.map((file) => basename(file.dest))).size !== files.length)
    throw new WorkflowCopyRefused("Two files would be copied to the same place. Nothing was copied.");
  if ((await transport.exec(["mkdir", "-p", "--", ...dirs], COMMAND_TIMEOUT_MS)).code !== 0)
    throw new WorkflowCopyRefused("Could not make the copied workflow directories on the server.");
  // Both must be the server root's own directories, not links elsewhere, before anything lands there.
  for (const dir of dirs)
    if ((await transport.exec(["realpath", "-e", "--", dir], COMMAND_TIMEOUT_MS)).stdout.trim() !== dir)
      throw new WorkflowCopyRefused(
        `${dir} on the server is not a directory of the ORCA server's own. Nothing was copied.`,
      );
  const digestOf = async (dest: string) => {
    const sums = await transport.exec(["sha256sum", "--", dest], COMMAND_TIMEOUT_MS);
    return sums.code === 0 ? /^([0-9a-f]{64}) /.exec(sums.stdout)?.[1] : undefined;
  };
  const missing: WorkflowFileCopy[] = [];
  for (const file of files) {
    if ((await transport.exec(["test", "-e", file.dest], COMMAND_TIMEOUT_MS)).code !== 0) missing.push(file);
    else if ((await digestOf(file.dest)) !== file.sha256)
      throw new WorkflowCopyRefused(`${file.dest} on the server holds something else. Nothing was overwritten.`);
  }
  if (missing.length) {
    const scratch = await pushCourier(transport, {
      version: "workflows",
      files: await Promise.all(
        missing.map(async (file) => ({
          name: basename(file.dest),
          path: file.file,
          sha256: file.sha256,
          size: (await stat(file.file)).size,
        })),
      ),
    }).catch((error: unknown) => {
      throw error instanceof CourierRefused ? new WorkflowCopyRefused(error.message) : error;
    });
    try {
      for (const file of missing) {
        // `-n`: never replaces what appeared there meanwhile; the digest below says whether it is this file.
        await transport.exec(
          ["cp", "-n", "--", `${scratch.path}/${basename(file.dest)}`, file.dest],
          COMMAND_TIMEOUT_MS,
        );
        if ((await digestOf(file.dest)) !== file.sha256)
          throw new WorkflowCopyRefused(`${file.dest} on the server holds something else. Nothing was overwritten.`);
      }
    } finally {
      await dropCourier(transport, scratch);
    }
  }
  return files.map((file) => file.dest);
}
