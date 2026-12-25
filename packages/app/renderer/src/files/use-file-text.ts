/**
 * The beginning of the text behind an address `use-file.ts` holds (#2541). Another address is another version, or
 * another file: its text is asked for afresh, and an answer about an earlier one is dropped.
 */
import { useEffect, useState } from "react";
import type { FileText } from "../../../src/files-bridge.js";

export type FileTextState = { state: "reading" } | ({ state: "ready" } & FileText) | { state: "failed" };

const READING: FileTextState = { state: "reading" };

/** `undefined`: nothing to read. */
export function useFileText(url: string | undefined): FileTextState | undefined {
  const [read, setRead] = useState<{ url: string; answer: FileTextState }>();
  useEffect(() => {
    if (url === undefined) return;
    let live = true;
    void window.orrery.files?.text({ url, part: "beginning" }).then((answer) => {
      if (live) setRead({ url, answer: answer.ok ? { state: "ready", ...answer.result } : { state: "failed" } });
    });
    return () => {
      live = false;
    };
  }, [url]);
  if (url === undefined) return undefined;
  return read?.url === url ? read.answer : READING;
}
