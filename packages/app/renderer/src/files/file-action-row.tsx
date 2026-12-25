/**
 * The controls under a file's name (#2542): open, save, save as, copy, drag out, and one line for
 * what came of it. `FilePreview` draws it for what it shows; `FileActions` is the same for a file
 * that something else shows, such as an artifact's text.
 *
 * A file that cannot be opened keeps its Open, off, and the line says why: a missing button would
 * leave a person looking for it.
 */
import type { JSX } from "react";
import { Button, Text, useKeepFocus } from "../ui/index.js";
import { useFileActions, type ActedFile, type FileActionsState } from "./use-file-actions.js";

const NOT_OPENED = "This kind of file can be saved but not opened from here.";
const WORKING = "Orrery is working on it.";

export function FileActionRow({
  name,
  waiting = false,
  act,
  show,
  busy,
  note,
  opens,
  copies,
  drag,
}: FileActionsState & {
  name: string;
  /** The file is not described yet, so there is nothing to act on. */
  waiting?: boolean;
}): JSX.Element {
  const keep = useKeepFocus<HTMLDivElement>();
  const control = (action: Parameters<typeof act>[0], title?: string) => {
    const reason = busy.has(action) ? WORKING : action === "open" && !opens && !waiting ? NOT_OPENED : undefined;
    return {
      size: "sm" as const,
      onClick: () => act(action),
      disabled: waiting || reason !== undefined,
      ...(reason === undefined ? { title } : { disabledReason: reason }),
    };
  };
  const line = note ?? (opens || waiting ? undefined : { text: NOT_OPENED });
  return (
    <div {...keep} className="orrery-file__act" role="group" aria-label={`Actions for ${name}`}>
      <div className="orrery-file__actions">
        <Button {...control("open", "Open a read-only copy in the system's program for it")}>Open</Button>
        <Button {...control("save", "Save to Downloads")} aria-label="Save to Downloads">
          Save
        </Button>
        <Button {...control("saveAs")}>Save as…</Button>
        {copies && (
          <Button {...control("copyImage", "Copy the picture")} aria-label="Copy the picture">
            Copy
          </Button>
        )}
        <Button
          size="sm"
          tone="ghost"
          title="Drag this to a folder or another app"
          disabled={waiting}
          {...(waiting ? {} : { ...drag, onClick: ({ detail }) => detail === 0 && drag.onPointerDown() })}
        >
          Drag out
        </Button>
      </div>
      {line !== undefined && (
        <div className="orrery-file__note">
          <Text style="caption" as="p">
            {line.text}
          </Text>
          {line.saved !== undefined && (
            <Button size="sm" onClick={() => show(line.saved!)}>
              Show in folder
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

/** The row on its own, for a file shown by something else. Nothing without the bridge's actions. */
export function FileActions(file: ActedFile): JSX.Element | null {
  const actions = useFileActions(file);
  return actions === undefined ? null : <FileActionRow {...actions} name={file.name} />;
}
