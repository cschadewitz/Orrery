/**
 * "Prompt templates" in the command palette (#1380): a keyless global command that opens the
 * Prompts tab of Workflows. Registered only when this daemon serves `templates.get`, so a daemon
 * with no template catalog lists no command for it.
 */
import { useEffect } from "react";
import { useMethodPresent } from "../chrome/use-connection.js";
import { useKeyboard } from "../keyboard-context.js";
import { promptsUrl } from "../route-table.js";

export function PalettePrompts({ onOpen }: { onOpen: (url: string) => void }): null {
  const keyboard = useKeyboard();
  const present = useMethodPresent("templates.get") && window.orca.templates !== undefined;
  useEffect(() => {
    if (!present) return;
    return keyboard.register({
      scope: "global",
      label: "Prompt templates",
      detail: "Open the Prompts tab of Workflows: every prompt template, partial and pack variant",
      action: () => onOpen(promptsUrl()),
    });
  }, [keyboard, onOpen, present]);
  return null;
}
