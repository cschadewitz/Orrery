/**
 * The deliverables block.
 *
 * Every rendered prompt ends with a machine-readable list of the artifacts the
 * step must produce. Agents (and humans) can read it; Orrery's watcher uses the
 * same list to know which files to wait for. The scripted test agent parses it
 * to know what to write.
 *
 *   <!-- orrery:deliverables
 *   - kind: spec
 *     path: /abs/workspace/.orrery/work/auth-api/spec.md
 *     required: true
 *   -->
 */
import { parse as parseYaml, stringify as stringifyYaml } from "yaml";
import { z } from "zod";

export const DeliverableSchema = z.object({
  kind: z.string(),
  name: z.string().optional(),
  path: z.string(),
  required: z.boolean().default(true),
  mediaType: z.string().optional(),
  /** Human-facing constraints copied from ArtifactValidation. */
  requiredFields: z.array(z.string()).optional(),
  fieldValues: z.record(z.string(), z.array(z.string())).optional(),
});
export type Deliverable = z.infer<typeof DeliverableSchema>;

const OPEN = "<!-- orrery:deliverables";
const CLOSE = "-->";

export function renderDeliverablesBlock(items: Deliverable[]): string {
  if (items.length === 0) return "";
  const human = items
    .map((d) => {
      const bits = [`**${d.kind}** at \`${d.path}\`${d.required ? "" : " (optional)"}`];
      if (d.requiredFields?.length) bits.push(`front matter must include: ${d.requiredFields.join(", ")}`);
      if (d.fieldValues)
        for (const [k, vs] of Object.entries(d.fieldValues)) bits.push(`\`${k}\` must be one of: ${vs.join(" | ")}`);
      return `- ${bits.join("; ")}`;
    })
    .join("\n");
  return `## Deliverables\n\nWhen you are done, make sure these files exist with the described content. Orrery reads them to continue the workflow.\n\n${human}\n\n${OPEN}\n${stringifyYaml(items).trimEnd()}\n${CLOSE}\n`;
}

/**
 * The prompt an agent turn sends (#1380): the rendered task, then the paragraph that fences the
 * turn to its supplied inputs and private output slot, then the deliverables block. One function
 * for the live turn and the dry run, so the text a dry run records is the text a live turn sends.
 */
export function composeAgentPrompt(task: string, deliverables: Deliverable[]): string {
  return (
    task +
    "\n\nUse only the explicitly supplied input artifacts as prior workflow context. Files in .orrery/work, " +
    ".orrery/program or .orrery-attempts from other runs or attempts are not inputs; do not explore or copy them. " +
    "Write this attempt's outputs only to the exact deliverable paths below.\n\n" +
    renderDeliverablesBlock(deliverables)
  );
}

export function parseDeliverablesBlock(text: string): Deliverable[] {
  const start = text.lastIndexOf(OPEN);
  if (start < 0) return [];
  const end = text.indexOf(CLOSE, start);
  if (end < 0) return [];
  const yaml = text.slice(start + OPEN.length, end);
  const raw = parseYaml(yaml) as unknown;
  if (!Array.isArray(raw)) return [];
  return raw.map((r) => DeliverableSchema.parse(r));
}
