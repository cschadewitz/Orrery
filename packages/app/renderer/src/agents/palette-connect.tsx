/** "Connect an agent" in the command palette (#1371), from any surface: it opens the Agents surface with the flow. */
import { useEffect } from "react";
import { useKeyboard } from "../keyboard-context.js";
import { connectAgentUrl } from "../route-table.js";

export function PaletteConnectAgent({ onOpen }: { onOpen: (url: string) => void }): null {
  const keyboard = useKeyboard();
  useEffect(
    () =>
      keyboard.register({
        scope: "global",
        label: "Connect an agent",
        detail: "Choose an agent, install and sign it in, then save and test it",
        action: () => onOpen(connectAgentUrl()),
      }),
    [keyboard, onOpen],
  );
  return null;
}
