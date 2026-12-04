/**
 * Renaming and deleting a workflow from the app (#1378): the parts with no React in them.
 *
 * The daemon reviews what refers to a workflow in its files and settings. It cannot see what
 * this computer keeps: a launch reviewed and retained in protected storage (#357) names its
 * workflow by id, and a rename or delete would leave it pointing at nothing. Main reads those
 * launches for the reviewed workspace and holds the review and the action to the target they
 * were read on (`src/main/workflow-manage.ts`); this file only words what comes back.
 */
/** A reference as the daemon names it, in words. */
export function referenceLabel(use: string): string {
  if (use.startsWith("setting:")) return `The ${use.slice("setting:".length)} setting`;
  if (use.startsWith("workflow:")) {
    const [, id, ...node] = use.split(":");
    return `Step ${node.join(":")} of ${id}`;
  }
  return use;
}

/** An unchecked entry: a file that does not parse, or a step that picks its workflow at run time. */
export function uncheckedLabel(entry: string): string {
  return entry.startsWith("workflow:")
    ? `${referenceLabel(entry)} picks its workflow when it runs`
    : `${entry} does not parse`;
}
