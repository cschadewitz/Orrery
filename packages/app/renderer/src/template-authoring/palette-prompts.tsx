/**
 * "Prompt templates" in the command palette (#1380): a keyless global command that opens the
 * Prompts tab of Workflows. Registered only when this daemon serves `templates.get`, so a daemon
 * with no template catalog lists no command for it.
 */
import { useEffect } from "react";
import { useMethodPresent } from "../chrome/use-connection.js";
import { useKeyboard } from "../keyboard-context.js";
import { newPromptUrl, promptsUrl } from "../route-table.js";

export function PalettePrompts({ onOpen }: { onOpen: (url: string) => void }): null {
  const keyboard = useKeyboard();
  const present = useMethodPresent("templates.get") && window.orrery.templates !== undefined;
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

/**
 * "New prompt template" (#1379): opens the Prompts tab with its New template sheet. Registered
 * only when this daemon serves `templates.create`.
 */
export function PaletteNewPrompt({ onOpen }: { onOpen: (url: string) => void }): null {
  const keyboard = useKeyboard();
  const present = useMethodPresent("templates.create") && window.orrery.templates !== undefined;
  useEffect(() => {
    if (!present) return;
    return keyboard.register({
      scope: "global",
      label: "New prompt template",
      detail: "Create a prompt template, blank or from a copy, and open it in the editor",
      action: () => onOpen(newPromptUrl()),
    });
  }, [keyboard, onOpen, present]);
  return null;
}
