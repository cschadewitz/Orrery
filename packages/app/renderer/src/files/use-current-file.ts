/**
 * Keeps a workspace file that is on screen current while its run works (#2545): the state half.
 *
 * When to ask is `ask-again.ts`'s, whether anything may still write the file `use-run-live.ts`'s, and
 * whether a person can see it `use-seen.ts`'s. The main process fetches and checks a newer version
 * before this hears of it (`src/main/files/remote-files.ts`). Here is decided what becomes of it:
 *
 * - **A picture** is decoded off screen, and then the element on screen gets its address. So there is
 *   no moment without a picture. One that was cut off or cannot be decoded is not shown: the version
 *   before it stays, with one line that says so.
 * - **Audio and video** are never changed under a person who may be listening: **Newer version**.
 *   So is text that was opened at a line (`pointed`), since the line may be another one by then.
 * - **Text** goes on while it is followed. For a person who scrolled up nothing moves: the newer
 *   version waits, and the button to the end says how many lines it has.
 * - **A file that is gone, or is not sent any more,** stays as it was last, with one line. Only one
 *   that holds a protected value now is taken away.
 *
 * Every address that is given here is released once: by what replaces it, by `use-file.ts`, which owns
 * the one on screen, or when the preview goes or opens the file afresh.
 */
import { useEffect, useRef, useState } from "react";
import { isTextMediaType, type WorkspaceFileRef } from "@orrery/protocol";
import type { FileText, NewerFile } from "../../../src/files-bridge.js";
import { AskAgain } from "./ask-again.js";
import { fileKind } from "./file-kind.js";
import type { OpenFile, ReadyFile } from "./use-file.js";
import { useRunLive } from "./use-run-live.js";
import { useSeen } from "./use-seen.js";

/** What the text of a file is shown from. */
export interface ShownText {
  /** Absent while it is fetched. */
  end?: FileText;
  /** It could not be fetched. */
  failed?: true;
  /** It goes on by itself, as far as the person has not scrolled away. */
  live: boolean;
  /** A newer version waits. `lines`: how many were added, when that is all that changed. */
  waiting?: { lines?: number };
  /** The person is at the end, or left it. Coming back to the end shows what waits. */
  onFollow: (following: boolean) => void;
}

export interface CurrentFile {
  /** Given the element that has to be seen for anything to be asked. */
  watch: (element: Element | null) => void;
  /** The line under the file, one of `NOTES`. It is there as long as the run works, so that nothing moves when it changes. */
  note?: string;
  /** Shows a newer recording that waits. */
  showNewer?: () => void;
  /** Present when the file is text. */
  text?: ShownText;
}

export const NOTES = {
  live: "Updates while the run works.",
  liveRecording: "Asks for a newer version while the run works.",
  newer: "There is a newer version of this file.",
  unshowable: "The newest version cannot be shown, and may be half written. This is an earlier one.",
  changing: "The file is being written. This is an earlier version.",
  gone: "The file is not in the run's folder now. This is the last version that could be shown.",
  omitted: (detail: string): string => `This is the last version that could be shown: ${detail}.`,
} as const;

/** A newer version than the one on screen, and why it is not shown. */
interface Waiting {
  file: ReadyFile;
  why: "unshowable" | "offered" | "held";
  lines?: number;
}

/** What the last answer said that is not a version. */
type Said = "changing" | "gone" | { detail: string };

const isText = ({ mediaType }: ReadyFile): boolean => fileKind(mediaType) === "other" && isTextMediaType(mediaType);
/** The two are shown in the same way, so one can take the place of the other. */
const sameKind = (a: ReadyFile, b: ReadyFile): boolean =>
  fileKind(a.mediaType) === fileKind(b.mediaType) && isText(a) === isText(b);

const release = (url: string): void => void window.orrery.files?.release({ url });

/** Whether the picture can be drawn. It is then in the page's memory, so an element shows it at once. */
async function decodes(url: string): Promise<boolean> {
  const picture = new Image();
  picture.src = url;
  return picture.decode().then(
    () => true,
    () => false,
  );
}

async function readText(url: string): Promise<FileText | undefined> {
  const answer = await window.orrery.files?.text({ url });
  return answer?.ok ? answer.result : undefined;
}

export function useCurrentFile(
  ref: WorkspaceFileRef,
  { opening, replace }: OpenFile,
  /** Text is shown at a line by the caller, which reads it. Here it is only asked about. */
  pointed = false,
): CurrentFile {
  const shown = opening.state === "ready" ? opening : undefined;
  /* The file as it was opened. Another opening starts all of this again. */
  const start = shown?.first?.url ?? shown?.url;

  const [waiting, setWaiting] = useState<Waiting>();
  const [said, setSaid] = useState<Said>();
  const [read, setRead] = useState<{ url: string; end: FileText | undefined }>();

  /* What an answer that comes later is held against. */
  const now = useRef<{
    start: string | undefined;
    shown: typeof shown;
    waiting: Waiting | undefined;
    follows: boolean;
  }>({
    start: undefined,
    shown: undefined,
    waiting: undefined,
    follows: false,
  });

  /** `file` waits in place of what waited before it. */
  const wait = (next: Waiting | undefined): void => {
    const { waiting: before } = now.current;
    if (before !== undefined && before.file.url !== next?.file.url) release(before.file.url);
    now.current.waiting = next;
    setWaiting(next);
  };
  /** `file` is shown, and nothing waits any more. The address is this file's from the first moment on. */
  const show = (file: ReadyFile, sameElement: boolean): void => {
    const { shown: old, waiting: before } = now.current;
    if (old === undefined) return;
    if (before !== undefined && before.file.url !== file.url) release(before.file.url);
    now.current.waiting = undefined;
    setWaiting(undefined);
    setSaid(undefined);
    const next = sameElement ? { ...file, first: old.first ?? { url: old.url, contentHash: old.contentHash } } : file;
    now.current.shown = next;
    replace(old.url, next);
  };
  /** The text first, so that there is no moment without one. */
  const showText = async (file: ReadyFile): Promise<void> => {
    const { start: began } = now.current;
    const end = await readText(file.url);
    if (now.current.start !== began || now.current.waiting?.file.url !== file.url) return;
    if (end === undefined) return;
    setRead({ url: file.url, end });
    show(file, true);
  };

  const take = async ({ file, unfinished, added }: Extract<NewerFile, { state: "newer" }>): Promise<void> => {
    const { start: began, shown: old, waiting: before } = now.current;
    if (old === undefined) return release(file.url);
    const kind = fileKind(file.mediaType);
    if (!sameKind(old, file) || unfinished) return wait({ file, why: "unshowable" });
    if (kind === "image") {
      const drawn = await decodes(file.url);
      if (now.current.start !== began) return release(file.url);
      return drawn ? show(file, true) : wait({ file, why: "unshowable" });
    }
    if (kind !== "other" || (pointed && isText(file))) return wait({ file, why: "offered" });
    if (!isText(file)) return show(file, true);
    const lines = before?.why === "held" ? before.lines : 0;
    wait({ file, why: "held", ...(added === undefined || lines === undefined ? {} : { lines: lines + added.lines }) });
    setSaid(undefined);
    if (now.current.follows) await showText(file);
  };

  /** Answers whether the file had changed. */
  const ask = async (): Promise<boolean> => {
    const { start: began, shown: old, waiting: before } = now.current;
    const files = window.orrery.files;
    if (old === undefined || files?.newer === undefined) return false;
    const answer = await files.newer({ url: (before?.file ?? old).url });
    if (now.current.start !== began) {
      if (answer.ok && answer.result.state === "newer") release(answer.result.file.url);
      return false;
    }
    if (!answer.ok) {
      // A daemon that could not be asked has said nothing about the file.
      if (answer.error.code === "FILE_NOT_FOUND") setSaid("gone");
      return false;
    }
    const { result } = answer;
    if (result.state === "same") setSaid(undefined);
    if (result.state === "changing") setSaid("changing");
    if (result.state === "omitted") {
      if (result.reason !== "protected") setSaid({ detail: result.detail });
      else if (now.current.shown !== undefined) replace(now.current.shown.url, result);
    }
    if (result.state === "newer") await take(result);
    return result.state === "newer" || result.state === "changing";
  };
  const latest = useRef(ask);
  useEffect(() => {
    latest.current = ask;
    now.current.shown = shown;
  });

  const asker = useRef<AskAgain>(undefined);
  useEffect(() => {
    if (start === undefined) return;
    const session = now.current;
    session.start = start;
    const again = new AskAgain(() => latest.current());
    asker.current = again;
    return () => {
      again.stop();
      asker.current = undefined;
      if (session.waiting !== undefined) release(session.waiting.file.url);
      Object.assign(session, { start: undefined, shown: undefined, waiting: undefined, follows: false });
      setWaiting(undefined);
      setSaid(undefined);
    };
  }, [start]);

  const [watch, seen] = useSeen();
  const live = useRunLive(ref, () => asker.current?.soon());
  /* A file that was opened from this computer is asked about elsewhere (`use-file.ts`). */
  const asks = live && shown?.lastChecked === undefined;
  useEffect(() => asker.current?.set({ live: asks, seen }), [start, asks, seen]);

  const url = shown !== undefined && isText(shown) && !pointed ? shown.url : undefined;
  const wanted = url !== undefined && read?.url !== url ? url : undefined;
  useEffect(() => {
    if (wanted === undefined) return;
    let here = true;
    void readText(wanted).then((end) => {
      if (here) setRead({ url: wanted, end });
    });
    return () => void (here = false);
  }, [wanted]);

  const line =
    waiting?.why === "offered"
      ? NOTES.newer
      : typeof said === "object"
        ? NOTES.omitted(said.detail)
        : said !== undefined
          ? NOTES[said]
          : waiting?.why === "unshowable"
            ? NOTES.unshowable
            : live && shown !== undefined
              ? NOTES[
                  (pointed && isText(shown)) || ["audio", "video"].includes(fileKind(shown.mediaType))
                    ? "liveRecording"
                    : "live"
                ]
              : undefined;
  return {
    watch,
    ...(line === undefined ? {} : { note: line }),
    ...(waiting?.why === "offered" ? { showNewer: () => show(waiting.file, false) } : {}),
    ...(url === undefined
      ? {}
      : {
          text: {
            live,
            ...(read?.url !== url ? {} : read.end === undefined ? { failed: true as const } : { end: read.end }),
            ...(waiting?.why === "held"
              ? { waiting: waiting.lines === undefined ? {} : { lines: waiting.lines } }
              : {}),
            onFollow: (following) => {
              now.current.follows = following;
              const held = now.current.waiting;
              if (following && held?.why === "held") void showText(held.file);
            },
          },
        }),
  };
}
