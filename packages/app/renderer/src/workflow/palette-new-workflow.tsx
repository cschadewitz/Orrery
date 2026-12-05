/**
 * "New workflow" in the command palette (#1373): a keyless global command that opens the
 * Workflows list with its New workflow sheet. Registered only when this daemon serves
 * `workflowDrafts.create`, so a daemon that cannot create one lists no command for it.
 */
import { useEffect } from "react";
import { useMethodPresent } from "../chrome/use-connection.js";
import { useKeyboard } from "../keyboard-context.js";
import { workflowsUrl } from "../route-table.js";

export function PaletteNewWorkflow({ onOpen }: { onOpen: (url: string) => void }): null {
  const keyboard = useKeyboard();
  const present = useMethodPresent("workflowDrafts.create") && window.orrery.workflowDrafts !== undefined;
  useEffect(() => {
    if (!present) return;
    return keyboard.register({
      scope: "global",
      label: "New workflow",
      detail: "Create a workflow, blank or from a copy, and open it in the editor",
      action: () => onOpen(workflowsUrl(true)),
    });
  }, [keyboard, onOpen, present]);
  return null;
}
