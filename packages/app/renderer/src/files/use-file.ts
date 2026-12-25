/**
 * One file of a run, opened for as long as something shows it: the state half of `FilePreview`.
 *
 * It owns the address. Every address `files.open` hands out is released exactly once: when the
 * component goes, when it is given another file, when a retry opens the file afresh, and when
 * the answer arrives after any of those. React's strict mode mounts twice, and the first mount's
 * answer is such a late one.
 *
 * A file that opened from this computer because its daemon could not be asked (`lastChecked`) is
 * asked about once it can be (#2546). Still that file: the line about it goes. Not any more: its
 * address has ended, and it is opened afresh, which shows what the daemon says now.
 *
 * What is returned is always about the file asked for now. An answer is kept with the question
 * it answers, so the render that switches files never shows the last one's bytes or refusal.
 *
 * It is about the connection of now, too. When the daemon changes or refuses the app's credential,
 * the main process ends the address, but an element that already loaded it would go on showing it
 * from the page's own memory. So the answer is dropped with the grant it was read under, and the
 * file is asked for again: the new connection's daemon says whether it has it.
 *
 * A sign-in that may not read workspace files can be replaced by one that may while this is on
 * screen (#2540). The push stream is opened again for that, so a file that was not permitted is
 * asked for again whenever it was.
 * While a run works, a newer version may take the place of the one that was opened (`replace`,
 * #2545, `use-current-file.ts`). Its address is then the one owned here, and the one before it is
 * released. `first` goes on naming the version it began with, for what outlives a version: the
 * element that shows it, and what the person chose for it.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { FileRef, ProtocolError } from "@orrery/protocol";
import type { FileHandle, KeptFileChecked } from "../../../src/files-bridge.js";
import { useAuthority, useSubscriptionGeneration } from "../chrome/use-connection.js";

export type ReadyFile = Extract<FileHandle, { state: "ready" }>;

/** A file on screen. `first`: the version it began with, once a newer one took its place. */
export type ShownFile = ReadyFile & { first?: { url: string; contentHash: string } };

export type FileOpening =
  | { state: "opening" }
  | ShownFile
  | Exclude<FileHandle, ReadyFile>
  /** `error` is the refused or unanswered call. Without one, the address was given and did not load. */
  | { state: "failed"; error?: ProtocolError };

export interface OpenFile {
  opening: FileOpening;
  /** The element showing `url` could not load it. An address no longer shown is ignored. */
  lost: (url: string) => void;
  /** Open the file again, from the start. */
  retry: () => void;
  /**
   * Show `next` where `url` is shown. Its address is owned here from then on, also when `url` is not
   * shown any more: then it is released, and nothing else happens.
   */
  replace: (url: string, next: ShownFile | Extract<FileHandle, { state: "omitted" }>) => void;
}

const OPENING: FileOpening = { state: "opening" };
const UNSUPPORTED: FileOpening = { state: "unsupported" };

export function useFile(file: FileRef): OpenFile {
  /* By value: a caller writes the ref inline, and a new object is not another file. */
  const key = JSON.stringify(file);
  const [attempt, setAttempt] = useState(0);
  const grant = useAuthority();
  const generation = useSubscriptionGeneration();
  const [answered, setAnswered] = useState<{
    key: string;
    attempt: number;
    grant: number | undefined;
    /** The generation of the push stream when it was asked. */
    generation: number;
    opening: FileOpening;
  }>();
  const swap = useRef<OpenFile["replace"]>(undefined);

  useEffect(() => {
    const files = window.orrery.files;
    if (files === undefined) return;
    let live = true;
    let url: string | undefined;
    const asked = window.orrery.connection.read().generation ?? 0;
    const checked = new Map<string, KeptFileChecked["state"]>();
    const settle = (): void => {
      const state = url === undefined ? undefined : checked.get(url);
      if (state === "ended") setAttempt((n) => n + 1);
      if (state === "current") {
        setAnswered((now) => {
          if (now?.opening.state !== "ready" || now.opening.url !== url) return now;
          const { lastChecked: _, ...opening } = now.opening;
          return { ...now, opening };
        });
      }
    };
    /* It can be asked about before this page has heard that it was opened, so all are noted. */
    const off = window.orrery.keptFiles?.onChecked((file) => {
      checked.set(file.url, file.state);
      if (file.url === url) settle();
    });
    void files.open({ ref: JSON.parse(key) as FileRef }).then((answer) => {
      const opening: FileOpening = answer.ok ? answer.result : { state: "failed", error: answer.error };
      if (opening.state === "ready") {
        if (!live) {
          void files.release({ url: opening.url });
          return;
        }
        url = opening.url;
      }
      if (!live) return;
      setAnswered({ key, attempt, grant, generation: asked, opening });
      settle();
    });
    swap.current = (from, next) => {
      const given = next.state === "ready" ? next.url : undefined;
      if (!live || url !== from) {
        if (given !== undefined) void files.release({ url: given });
        return;
      }
      url = given;
      setAnswered({ key, attempt, grant, generation: asked, opening: next });
      void files.release({ url: from });
    };
    return () => {
      live = false;
      off?.();
      if (url !== undefined) void files.release({ url });
    };
  }, [key, attempt, grant]);

  useEffect(() => {
    if (answered?.opening.state === "not-permitted" && answered.generation < generation) setAttempt((n) => n + 1);
  }, [answered, generation]);

  const lost = useCallback((url: string) => {
    setAnswered((now) =>
      now?.opening.state === "ready" && now.opening.url === url ? { ...now, opening: { state: "failed" } } : now,
    );
  }, []);
  const retry = useCallback(() => setAttempt((n) => n + 1), []);
  const replace = useCallback<OpenFile["replace"]>((url, next) => swap.current?.(url, next), []);

  const current =
    answered?.key === key && answered.attempt === attempt && answered.grant === grant ? answered.opening : OPENING;
  return { opening: window.orrery.files === undefined ? UNSUPPORTED : current, lost, retry, replace };
}
