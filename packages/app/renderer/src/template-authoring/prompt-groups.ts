/**
 * The Prompts list's groups (#1380): prompt templates, partials and pack variants, which the
 * old single dropdown mixed together.
 *
 * - A **pack variant** is `<pack>/<id>` where `<id>` is itself in the catalog: the template a
 *   pack swaps in for that id (`resolveTemplate` tries `<pack>/<id>`, then `<id>`).
 * - A **partial** is an id some other asset includes by exact id, and that no step uses directly.
 * - Everything else is a **prompt template**.
 *
 * Draft variants (created in this session and not yet saved) join the pack variants; a new
 * template (#1379), which has a `path`, joins the prompt templates.
 */
import type { TemplateAsset } from "./model.js";

export interface PromptRow {
  key: string;
  id: string;
  /** Workflow steps that use it, as the catalog reports them. */
  usedBy: readonly string[];
  /** Created here and not saved yet. */
  draft?: true;
}

export interface PromptGroups {
  templates: PromptRow[];
  partials: PromptRow[];
  variants: PromptRow[];
}

export function promptGroups(
  assets: readonly TemplateAsset[],
  drafts: readonly { key: string; id: string; path?: string }[] = [],
): PromptGroups {
  const ids = new Set(assets.map((asset) => asset.id));
  const included = new Set(assets.flatMap((asset) => asset.partials));
  const groups: PromptGroups = { templates: [], partials: [], variants: [] };
  const byId = (a: PromptRow, b: PromptRow) => a.id.localeCompare(b.id);
  for (const asset of assets) {
    const row: PromptRow = { key: asset.key, id: asset.id, usedBy: asset.usedBy };
    const slash = asset.id.indexOf("/");
    if (slash > 0 && ids.has(asset.id.slice(slash + 1))) groups.variants.push(row);
    else if (included.has(asset.id) && asset.usedBy.length === 0) groups.partials.push(row);
    else groups.templates.push(row);
  }
  for (const draft of drafts)
    if (!assets.some((asset) => asset.key === draft.key))
      (draft.path !== undefined ? groups.templates : groups.variants).push({
        key: draft.key,
        id: draft.id,
        usedBy: [],
        draft: true,
      });
  groups.templates.sort(byId);
  groups.partials.sort(byId);
  groups.variants.sort(byId);
  return groups;
}
