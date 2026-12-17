/**
 * Paging a list read by cursor (#2009): the page holds the cursors of the pages before the one
 * shown, in memory only. A cursor is opaque, handed back as received, and never put in a URL.
 */
import { useEffect } from "react";

/** One list's paging, as the page holds it. */
export interface Paging {
  /** 0 for the first page. */
  readonly page: number;
  readonly newer: (() => void) | undefined;
  readonly older: ((cursor: string) => void) | undefined;
  /** The daemon said the cursors no longer hold: back to page one. */
  readonly restart: () => void;
}

/** Back to page one when the daemon says the list moved on (`restartRequired`). Renders nothing. */
export function Restart({ when, paging }: { when: boolean; paging: Paging }): null {
  useEffect(() => {
    if (when) paging.restart();
  }, [when, paging]);
  return null;
}
