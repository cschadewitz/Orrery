/**
 * The chrome's notice for a configuration save made outside Settings that could not be bound for
 * reopening (#2197). Drawn under the header with the other notices, so it stays visible across
 * surfaces until a later bind succeeds or the person dismisses it. The sentence says why and what
 * to do before quitting; the sheet that saved only announces it.
 */
import { useSyncExternalStore, type JSX } from "react";
import { Button, textClass } from "../ui/index.js";
import { reopenRefusal, setReopenRefusal, subscribeReopenRefusal } from "./reopen-binding.js";

export function ReopenNotice(): JSX.Element | null {
  const refusal = useSyncExternalStore(subscribeReopenRefusal, reopenRefusal);
  if (refusal === undefined) return null;
  return (
    <div className={`orrery-banner ${textClass("caption")}`} role="status" data-reopen-binding="refused">
      <span>{refusal}</span>
      <span className="orrery-spacer" />
      <Button size="sm" tone="ghost" onClick={() => setReopenRefusal(undefined)}>
        Dismiss
      </Button>
    </div>
  );
}
