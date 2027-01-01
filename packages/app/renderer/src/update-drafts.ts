/** Draft owners register with the app-wide restart guard; no second copy of their data. */
import { useLayoutEffect, useRef } from "react";
/** What is unsaved: gone with the screen it is on, or kept by its owner when the daemon changes. */
type Held = "screen" | "kept" | undefined;
const drafts = new Map<symbol, Held>();
/** Something unsaved would be lost if this window went. */
export function hasUpdateDrafts(): boolean {
  return [...drafts.values()].some((held) => held !== undefined);
}
/** Something unsaved would be lost if the daemon on screen were replaced by another. */
export function hasScreenDrafts(): boolean {
  return [...drafts.values()].includes("screen");
}
/** `kept`: the owner holds it by workspace and outside React, so it is back when that workspace is. */
export function useUpdateDraft(dirty: boolean, kept = false): void {
  const id = useRef(Symbol("draft"));
  useLayoutEffect(() => {
    const key = id.current;
    drafts.set(key, dirty ? (kept ? "kept" : "screen") : undefined);
    return () => {
      drafts.delete(key);
    };
  }, [dirty, kept]);
}
