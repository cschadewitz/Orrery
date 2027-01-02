/**
 * The status bar's cell for files that take a while (#2542): what is being done, how much of the
 * file is here, and Cancel. The main process says which, and only after a second, so a quick one
 * is never seen. The numbers are bytes that arrived; there is no estimate and no percentage
 * (docs/design/RULES.md rule 12).
 *
 * With nothing under way it shows the failures nobody was looking at (`late-failures.ts`).
 */
import { useEffect, useState, useSyncExternalStore, type JSX } from "react";
import type { FileActionsBridge, FileProgress as Progress } from "../../../src/files-bridge.js";
import { Button, bytesInWords, countedOf, unit, useKeepFocus } from "../ui/index.js";
import { lateFailures } from "./late-failures.js";

const DOING: Readonly<Record<Exclude<Progress["action"], "saveAll">, string>> = {
  open: "Opening",
  save: "Saving",
  saveAs: "Saving",
  copyImage: "Copying",
  prepareDrag: "Getting",
};

const doing = (action: keyof typeof DOING, name: string | undefined): string =>
  name === undefined ? "Asking the daemon about a file" : `${DOING[action]} ${name}`;

/** Every file of a run or a step (#2544): files that are done, of how many once they are all listed. */
const savingAll = ({ files }: Progress): string =>
  files?.total === undefined ? "Listing the files to save" : `Saving ${countedOf(files.done, files.total, "file")}`;

export function FileProgress(): JSX.Element | null {
  const actions = window.orrery.files?.actions;
  return actions === undefined ? null : <Cell actions={actions} />;
}

function Cell({ actions }: { actions: FileActionsBridge }): JSX.Element {
  const [running, setRunning] = useState<readonly Progress[]>([]);
  useEffect(() => actions.onProgress(setRunning), [actions]);
  const failures = useSyncExternalStore(lateFailures.subscribe, lateFailures.read, lateFailures.read);
  const keep = useKeepFocus<HTMLDivElement>();
  const [first, ...others] = running;

  let content: JSX.Element | undefined;
  if (first !== undefined) {
    const what = first.action === "saveAll" ? savingAll(first) : doing(first.action, first.file?.name);
    content = (
      <>
        <span className="orrery-truncate" title={what}>
          {what}
        </span>
        {first.file !== undefined && first.action !== "saveAll" && (
          <span>{`${bytesInWords(first.file.received)} of ${bytesInWords(first.file.size)}`}</span>
        )}
        {others.length > 0 && <span>{`and ${unit(others.length, "more")}`}</span>}
        <Button size="sm" aria-label={`Cancel: ${what}`} onClick={() => void actions.cancel({ id: first.id })}>
          Cancel
        </Button>
      </>
    );
  } else if (failures[0] !== undefined) {
    content = (
      <>
        <span className="orrery-truncate" title={failures[0]}>
          {failures[0]}
        </span>
        <Button size="sm" onClick={lateFailures.dismiss}>
          Dismiss
        </Button>
      </>
    );
  }
  return (
    <div {...keep} className="orrery-statusbar__file" role="group" aria-label="Files">
      {content}
    </div>
  );
}
