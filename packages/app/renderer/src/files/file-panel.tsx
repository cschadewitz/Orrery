/**
 * The docked panel's body while it shows one file (#2541): `FilePreview` over whatever `FileRef`
 * it was asked for, an artifact, a picture a tool returned or a file in a run's workspace.
 *
 * It takes focus when a file is opened, so the next `Tab` is the file's own controls and a screen
 * reader says which file this is. `chrome/use-dock.ts` gives focus back.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import { StateView } from "../ui/index.js";
import { FilePreview } from "./file-preview.js";
import { fileTargetName, type OpenFileRequest } from "./open-file.js";

export function FilePanel({ request }: { request: OpenFileRequest }): JSX.Element {
  const { ref: file, seq, line } = request;
  const name = fileTargetName(request);
  const panel = useRef<HTMLElement>(null);
  const [unsupported, setUnsupported] = useState<number>();

  useEffect(() => panel.current?.focus({ preventScroll: true }), [seq]);

  return (
    <section ref={panel} className="orrery-filepanel" aria-label={`File ${name}`} tabIndex={-1} data-file-panel="">
      {unsupported === seq ? (
        <StateView kind="empty" title="Not shown here" body="This daemon does not send the files of a run." />
      ) : (
        <FilePreview
          file={file}
          name={name}
          mediaType=""
          text={{ line, asked: seq }}
          onUnsupported={() => setUnsupported(seq)}
        />
      )}
    </section>
  );
}
