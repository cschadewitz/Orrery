/**
 * What "Insert variable" offers in the template editor (#1380): the context a prompt template
 * can read, so nobody has to look it up in `docs/DATA-MODEL.md` ("Expression / template
 * context"). Each entry is the exact text inserted, in the renderer's own syntax.
 *
 * In order: the artifacts this template declares it requires (`requires:`), then, when the editor
 * is opened from a step, that step's own inputs, variables and outputs (`step-variables.ts`), then
 * the documented context records, then the partials of the catalog, which a template includes by
 * exact id.
 */
import type { TemplateAsset } from "./model.js";
import { promptGroups } from "./prompt-groups.js";

export interface TemplateVariable {
  /** The text inserted at the cursor. */
  snippet: string;
  label: string;
  /** One word for the menu's trailing meta. */
  group:
    | "Required"
    | "Step input"
    | "Step variable"
    | "Step output"
    | "Artifact"
    | "Work item"
    | "Request"
    | "Workspace"
    | "Run"
    | "Step"
    | "Partial";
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
  step: readonly TemplateVariable[] = [],
): TemplateVariable[] {
  const required = (asset?.requires ?? []).map((name): TemplateVariable => ({
    snippet: `{{ artifacts.${name}.content }}`,
    label: `The ${name} artifact`,
    group: "Required",
  }));
  const partials = promptGroups(assets)
    .partials.filter((row) => row.id !== asset?.id)
    .map((row): TemplateVariable => ({ snippet: `{{> ${row.id} }}`, label: `Include ${row.id}`, group: "Partial" }));
  // A step's own context (#1380) follows what the template requires; an entry already listed once
  // is not listed again.
  const seen = new Set<string>();
  return [...required, ...step, ...DOCUMENTED, ...partials].filter((entry) =>
    seen.has(entry.snippet) ? false : (seen.add(entry.snippet), true),
  );
}

/**
 * The index in `raw` of `offset` in `shown`, the textarea's value. A browser's textarea reports
 * its value with every CRLF (and lone CR) as one LF, while the source keeps its own line endings
 * (#1473 review); where the two are the same text, offsets are the same.
 */
function rawIndex(raw: string, shown: string, offset: number): number {
  let i = 0;
  let j = 0;
  while (i < raw.length && j < offset) {
    if (raw[i] === "\r" && shown[j] === "\n") i += raw[i + 1] === "\n" ? 2 : 1;
    else i++;
    j++;
  }
  return i;
}

/**
 * `raw` with `snippet` in place of the selection `[start, end)`, read as offsets into `shown`, the
 * textarea's value (by default the source itself). The snippet takes the source's line ending, so
 * a CRLF template stays CRLF. `cursor` is where the caret goes, in the same offsets as `shown`.
 */
export function insertAt(
  raw: string,
  snippet: string,
  start: number,
  end: number = start,
  shown: string = raw,
): { text: string; cursor: number } {
  const from = rawIndex(raw, shown, Math.max(0, start));
  const to = Math.max(from, rawIndex(raw, shown, Math.max(start, end)));
  const inserted = raw.includes("\r\n") ? snippet.replace(/\r?\n/g, "\r\n") : snippet;
  const text = raw.slice(0, from) + inserted + raw.slice(to);
  // A textarea that showed line breaks as LF shows the new text that way too.
  const normalized = shown !== raw;
  const width = (part: string) => (normalized ? part.replace(/\r\n?/g, "\n").length : part.length);
  return { text, cursor: width(raw.slice(0, from)) + width(inserted) };
}
