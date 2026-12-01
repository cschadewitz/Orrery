/**
 * The standard workflows the desktop app ships as starters (#1377): `ai-sdlc`, `program` and
 * `plan-resume`, each with every prompt template it uses - the ones its steps name and the
 * partials those include, transitively - and the agent roles its steps ask for.
 *
 * They are this build's own files: shipped beside app.asar under `starters/` (electron-builder's
 * `extraResources`), or read from the checkout's `workflows/` and `templates/` in development.
 * The renderer sends a starter whole in `workflowDrafts.create`, so a daemon that does not ship
 * these files - a remote one, an older bundle - creates it all the same.
 */
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { parse } from "yaml";

/** Which of the repository's workflows are starters, in the order the sheet lists them. */
export const STARTER_IDS = ["ai-sdlc", "program", "plan-resume"] as const;

export interface WorkflowStarter {
  id: string;
  name: string;
  description?: string;
  /** The agent roles its steps name: what the configuration's agents need to fill. */
  roles: readonly string[];
  /** The workflow file's bytes. */
  text: string;
  /** Every template it uses, partials included: id and file bytes. */
  templates: readonly { id: string; text: string }[];
}

/** A template id the starters may name: a path of plain names. */
const TEMPLATE_ID = /^[A-Za-z0-9][A-Za-z0-9_-]*(?:\/[A-Za-z0-9][A-Za-z0-9_-]*)*$/;
/** `{{> partials/x }}`: the partial references a template body includes. */
const PARTIAL = /\{\{>\s*([^\s}]+)\s*\}\}/g;

/** Walk a workflow document for each step's `template` and `agent.role`, nested graphs included. */
function collect(value: unknown, into: { templates: Set<string>; roles: Set<string> }): void {
  if (Array.isArray(value)) {
    for (const item of value) collect(item, into);
    return;
  }
  if (!value || typeof value !== "object") return;
  const record = value as Record<string, unknown>;
  if (typeof record.template === "string") into.templates.add(record.template);
  const agent = record.agent;
  if (agent && typeof agent === "object" && typeof (agent as { role?: unknown }).role === "string")
    into.roles.add((agent as { role: string }).role);
  for (const child of Object.values(record)) collect(child, into);
}

/** Read the starters from `root`, which holds `workflows/` and `templates/`. */
export async function loadStarters(root: string): Promise<WorkflowStarter[]> {
  const starters: WorkflowStarter[] = [];
  for (const id of STARTER_IDS) {
    const text = await readFile(join(root, "workflows", `${id}.yaml`), "utf8");
    const document = parse(text) as { id?: unknown; name?: unknown; description?: unknown; nodes?: unknown };
    if (document.id !== id) throw new Error(`starter ${id}: the file names itself ${String(document.id)}`);
    const found = { templates: new Set<string>(), roles: new Set<string>() };
    collect(document.nodes, found);
    const templates = new Map<string, string>();
    const queue = [...found.templates];
    while (queue.length) {
      const template = queue.shift()!;
      if (templates.has(template)) continue;
      if (!TEMPLATE_ID.test(template)) throw new Error(`starter ${id}: template id ${template} is not a path`);
      const body = await readFile(join(root, "templates", ...template.split("/")) + ".md", "utf8");
      templates.set(template, body);
      for (const match of body.matchAll(PARTIAL)) queue.push(match[1]!);
    }
    starters.push({
      id,
      name: typeof document.name === "string" ? document.name : id,
      ...(typeof document.description === "string" ? { description: document.description } : {}),
      roles: [...found.roles].sort(),
      text,
      templates: [...templates].map(([templateId, body]) => ({ id: templateId, text: body })),
    });
  }
  return starters;
}
