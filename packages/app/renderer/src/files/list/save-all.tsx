/**
 * Saving every file of a run or a step into a folder (#2544): the button, and what came of it. The
 * main process lists the files again, asks for the folder, and says while it works how far it is
 * (`file-progress.tsx`, with Cancel); `src/main/files/file-actions.ts` has the rules.
 *
 * All means all: the filter over the list is for looking. What was not saved is named with the
 * reason. When nobody looks at the section any more, a failure is told in the status bar.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type { FileActionsBridge, SaveAllResult } from "../../../../src/files-bridge.js";
import { useAnnounce } from "../../a11y/announce-context.js";
import { Button, Text, counted, textClass, useKeepFocus } from "../../ui/index.js";
import { lateFailures } from "../late-failures.js";

type Told = Exclude<SaveAllResult, { state: "cancelled" }>;

export interface SaveAllState {
  busy: boolean;
  told: Told | undefined;
  save: () => void;
  show: (saved: string) => void;
  dismiss: () => void;
}

const NOT_STARTED: Told = { state: "failed", detail: "Orrery could not start that. Try again." };

export function useSaveAll(actions: FileActionsBridge | undefined, of: { runId: string; stepRunId?: string }) {
  const announce = useAnnounce();
  const [busy, setBusy] = useState(false);
  const [told, setTold] = useState<Told>();
  const here = useRef(false);
  useEffect(() => {
    here.current = true;
    return () => void (here.current = false);
  }, []);
  if (actions === undefined) return undefined;

  const save = (): void => {
    setBusy(true);
    setTold(undefined);
    void actions.saveAll(of).then((answer) => {
      const result = answer.ok ? answer.result : NOT_STARTED;
      const words = result.state === "cancelled" ? undefined : inWords(result);
      if (!here.current) {
        if (words !== undefined && failed(result)) lateFailures.add(`Save all: ${words}`);
        return;
      }
      setBusy(false);
      if (result.state === "cancelled") return;
      setTold(result);
      announce(inWords(result));
    });
  };
  const show = (saved: string): void =>
    void actions.show({ saved }).then((answer) => {
      if (here.current && (!answer.ok || !answer.result))
        setTold({ state: "failed", detail: "The folder is not there any more." });
    });
  return { busy, told, save, show, dismiss: () => setTold(undefined) } satisfies SaveAllState;
}

const failed = (result: SaveAllResult): boolean =>
  result.state === "failed" || (result.state === "savedAll" && result.missing > 0);

function inWords(result: Told): string {
  if (result.state === "failed") return result.detail;
  const { count, folder, missing, stopped, unmarked = 0, incomplete, withheld } = result;
  return [
    count === 0 ? "No file was saved." : `Saved ${counted(count, "file")} to ${folder}.`,
    ...(missing === 0 ? [] : [`${counted(missing, "file")} ${missing === 1 ? "was" : "were"} not saved.`]),
    ...(stopped === undefined ? [] : [stopped]),
    ...(unmarked === 0
      ? []
      : [`The system's mark for files from the internet could not be set on ${counted(unmarked, "file")}.`]),
    ...(withheld ? [WITHHELD] : []),
    ...(incomplete === undefined ? [] : [incomplete]),
  ].join(" ");
}

/** Said by the list as well. */
export const WITHHELD = "Files in the folder the run worked in are left out, because this app may not read them.";

export function SaveAllButton({ busy, save, of }: SaveAllState & { of: string }): JSX.Element {
  return (
    <Button
      size="sm"
      onClick={save}
      {...(busy
        ? { disabled: true, disabledReason: "Orrery is saving the files." }
        : { title: `Save every file of this ${of} to a folder` })}
    >
      Save all…
    </Button>
  );
}

export function SaveAllNote({ told, show, dismiss }: SaveAllState): JSX.Element {
  const keep = useKeepFocus<HTMLDivElement>();
  const named = told?.state === "savedAll" ? told.failed : [];
  return (
    <div {...keep} className="orrery-files__saved" role="group" aria-label="Save all">
      {told !== undefined && (
        <>
          <div className="orrery-file__note">
            <Text style="caption" as="p">
              {inWords(told)}
            </Text>
            {told.state === "savedAll" && (
              <Button size="sm" onClick={() => show(told.saved)}>
                Show in folder
              </Button>
            )}
            <Button size="sm" tone="ghost" onClick={dismiss}>
              Dismiss
            </Button>
          </div>
          {named.length > 0 && (
            <details>
              <summary className={textClass("caption")}>{`What failed: ${counted(named.length, "file")}`}</summary>
              <ul className="orrery-files__failed">
                {named.map(({ name, detail }, index) => (
                  <li key={index}>
                    <Text style="mono-id">{name}</Text> <Text style="caption">{detail}</Text>
                  </li>
                ))}
              </ul>
            </details>
          )}
        </>
      )}
    </div>
  );
}
