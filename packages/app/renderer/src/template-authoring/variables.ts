/**
 * What "Insert variable" offers in the template editor (#1380): the context a prompt template
 * can read, so nobody has to look it up in `docs/DATA-MODEL.md` ("Expression / template
 * context"). Each entry is the exact text inserted, in the renderer's own syntax.
 *
 * In order: the artifacts this template declares it requires (`requires:`), then the documented
 * context records, then the partials of the catalog, which a template includes by exact id.
 */
import type { TemplateAsset } from "./model.js";
import { promptGroups } from "./prompt-groups.js";

export interface TemplateVariable {
  /** The text inserted at the cursor. */
  snippet: string;
  label: string;
  /** One word for the menu's trailing meta. */
  group: "Required" | "Work item" | "Request" | "Workspace" | "Run" | "Step" | "Partial";
}

/** The documented context every agent step's prompt is rendered with. */
const DOCUMENTED: readonly TemplateVariable[] = [
  { snippet: "{{ workItem.title }}", label: "Work item title", group: "Work item" },
  { snippet: "{{ workItem.description }}", label: "Work item description", group: "Work item" },
  { snippet: "{{ workItem.slug }}", label: "Work item slug", group: "Work item" },
  {
    snippet: "{{#each workItem.acceptanceCriteria as criterion}}\n- {{ criterion }}\n{{/each}}",
    label: "Work item acceptance criteria, one per line",
    group: "Work item",
  },
  { snippet: "{{ request.title }}", label: "Request title", group: "Request" },
  { snippet: "{{ request.body }}", label: "Request body", group: "Request" },
  { snippet: "{{ workspace.cwd }}", label: "Workspace folder", group: "Workspace" },
  { snippet: "{{ workspace.branch }}", label: "Workspace branch", group: "Workspace" },
  { snippet: "{{ run.id }}", label: "Run id", group: "Run" },
  { snippet: "{{ now }}", label: "Current time", group: "Run" },
  { snippet: "{{ vars.name }}", label: "A run variable (replace name)", group: "Run" },
  { snippet: "{{ choice }}", label: "Latest decision choice", group: "Step" },
  { snippet: "{{ inputs.name.content }}", label: "A step input by its alias (replace name)", group: "Step" },
];

export function templateVariables(
  asset: Pick<TemplateAsset, "id" | "requires"> | undefined,
  assets: readonly TemplateAsset[],
): TemplateVariable[] {
  const required = (asset?.requires ?? []).map((name): TemplateVariable => ({
    snippet: `{{ artifacts.${name}.content }}`,
    label: `The ${name} artifact`,
    group: "Required",
  }));
  const partials = promptGroups(assets)
    .partials.filter((row) => row.id !== asset?.id)
    .map((row): TemplateVariable => ({ snippet: `{{> ${row.id} }}`, label: `Include ${row.id}`, group: "Partial" }));
  return [...required, ...DOCUMENTED, ...partials];
}

/** `text` with `snippet` in place of the selection `[start, end)`, and where the cursor goes after. */
export function insertAt(
  text: string,
  snippet: string,
  start: number,
  end: number = start,
): { text: string; cursor: number } {
  const from = Math.max(0, Math.min(start, text.length));
  const to = Math.max(from, Math.min(end, text.length));
  return { text: text.slice(0, from) + snippet + text.slice(to), cursor: from + snippet.length };
}
