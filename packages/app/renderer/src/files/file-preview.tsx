/**
 * `FilePreview` — one file of a run, shown where it is named: a picture, a recording, a video, or
 * a card with its name, type and size (#2538, behind the incubating flag `remote-files`).
 *
 * It knows a `FileRef` and nothing about what kind of record that is, so an artifact, a picture a
 * tool returned and a workspace file are shown by the same component. `use-file.ts` opens and
 * releases the address; `file-view.tsx` draws the state. Where the bridge has actions (#2542), the
 * file can also be opened, saved, copied and dragged out from here. Text is a card too, unless the
 * caller asks for its body (`text`, #2541).
 */
import { useEffect, type JSX } from "react";
import { isTextMediaType, type FileRef } from "@orrery/protocol";
import { useMediaQuery } from "../chrome/use-media-query.js";
import { FileActionRow } from "./file-action-row.js";
import { fileKind } from "./file-kind.js";
import { FileText } from "./file-text.js";
import { FileView, type PictureSize } from "./file-view.js";
import { useFileActions } from "./use-file-actions.js";
import { useFile } from "./use-file.js";
import { useFileText } from "./use-file-text.js";
import { workspacesRefused } from "./workspace-access.js";

export interface FilePreviewProps {
  file: FileRef;
  /** What the caller already knows, shown until the daemon has described the file. */
  name: string;
  mediaType: string;
  size?: number;
  /** Set when the caller draws one `PictureSizeControl` for several pictures. */
  pictureSize?: PictureSize;
  /** Show the body of a text file, at `line` (counted from 1). A new `asked` goes there again. */
  text?: { line?: number | undefined; asked: number };
  /** There are no `files.*` methods to ask. The caller shows what it showed before them. */
  onUnsupported: () => void;
}

export function FilePreview({ file, text: wanted, onUnsupported, ...view }: FilePreviewProps): JSX.Element | null {
  const { opening, lost, retry } = useFile(file);
  const reducedMotion = useMediaQuery("(prefers-reduced-motion: reduce)");
  const unsupported = opening.state === "unsupported";
  useEffect(() => {
    if (unsupported) onUnsupported();
  }, [unsupported, onUnsupported]);

  const refused = file.kind === "workspace" && opening.state === "failed" && opening.error?.code === "AUTH_FORBIDDEN";
  useEffect(() => {
    if (refused) workspacesRefused();
  }, [refused]);

  const ready = opening.state === "ready" ? opening : undefined;
  const isText =
    wanted !== undefined &&
    ready !== undefined &&
    fileKind(ready.mediaType) === "other" &&
    isTextMediaType(ready.mediaType);
  const text = useFileText(isText ? ready.url : undefined);
  const actions = useFileActions({
    file,
    url: ready?.url,
    version: ready?.contentHash,
    name: ready?.name ?? view.name,
    mediaType: ready?.mediaType ?? view.mediaType,
    size: ready?.size ?? view.size,
  });

  return unsupported ? null : (
    <FileView
      {...view}
      opening={opening}
      reducedMotion={reducedMotion}
      onLost={lost}
      onRetry={retry}
      reading={text !== undefined && text.state !== "ready" ? text.state : undefined}
      text={
        text?.state === "ready" && ready !== undefined ? (
          <FileText name={ready.name} text={text.text} cut={text.cut} {...wanted} />
        ) : undefined
      }
      // A file the daemon will not send cannot be saved either.
      {...(actions === undefined || opening.state === "omitted" || opening.state === "not-permitted"
        ? {}
        : {
            pictureDrag: actions.drag,
            actions: (
              <FileActionRow {...actions} name={ready?.name ?? view.name} waiting={opening.state === "opening"} />
            ),
          })}
    />
  );
}
