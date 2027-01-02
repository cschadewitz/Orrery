/**
 * Files (#2547): what a run made and what its agents returned, on the run's page. A picture and a
 * recording are shown where they are named, a video and text when they are asked for, and every file
 * the daemon sends has a download link. It is drawn with `@orrery/design`'s
 * `.orrery-file`, as the app's own preview is.
 *
 * - **Nothing plays or loads by itself** but a picture that is in view, and one that may move waits
 *   for a button under reduced motion.
 * - **Nothing moves when the bytes arrive.** Each preview stands in a frame of a fixed height.
 * - **A file is never a document here.** HTML, SVG and Markdown are shown as they are written, in a
 *   text node. How a file may be shown is the daemon's word (`preview`), not a guess from its name.
 * - **Text goes when it is not the file's any more**, as when a value in it becomes protected: the
 *   daemon's `revision` says so. What plays is left alone.
 * - **A name is somebody else's words**: text, through `plain`, cut at its end.
 * - **A file that is not sent says why**, in the daemon's own sentence. A hub's member keeps its
 *   files to itself, so the page says where to open them.
 */
import { useContext, useEffect, useRef, useState, type JSX, type ReactNode } from "react";
import type { DashboardFile } from "@orrery/protocol";
import { PART_GRANTS } from "../contract.js";
import type { ReadState } from "../controller.js";
import { fileHref, readFileText, TEXT_BYTES } from "../file-bytes.js";
import type { FilesData } from "../read-packet.js";
import { AsOf, ObjectId, OnDaemon, Part, Pending, Time } from "../ui.js";
import { bytes, counted, plain } from "../words.js";

/** The displayed types that can hold a moving picture. The daemon does not say whether this one does. */
const MAY_MOVE = ["image/gif", "image/webp", "image/avif"];

/**
 * What is shown only when a person asks. A video then reads its first frame, and a run with many of
 * them does not have the page read every one.
 */
const ON_REQUEST = ["text", "video"];

/** One sentence where the file would have been, and the one thing to do about it, if any. */
function Says({ children, action }: { children: string; action?: [label: string, act: () => void] }): JSX.Element {
  return (
    <div className="orrery-file__says" role="status">
      <p className="orrery-text-label">{children}</p>
      {action && (
        <button type="button" className="orrery-btn orrery-btn--sm orrery-text-label" onClick={action[1]}>
          {action[0]}
        </button>
      )}
    </div>
  );
}

/** The start of a text file, as it is written. */
function TextPreview({ file, name, onLost }: { file: DashboardFile; name: string; onLost: () => void }): JSX.Element {
  const [text, setText] = useState(file.size === 0 ? "" : undefined);
  const lost = useRef(onLost);
  lost.current = onLost;
  useEffect(() => {
    if (file.size === 0) return;
    let left = false;
    void readFileText(file.file!).then((read) => {
      if (left) return;
      if (read === undefined) lost.current();
      else setText(read);
    });
    return () => {
      left = true;
    };
  }, [file.file, file.size]);
  if (text === undefined) return <Says>Reading the file.</Says>;
  if (text === "") return <Says>This file is empty.</Says>;
  return (
    // Focusable, so that a keyboard scrolls it.
    <div className="orrery-dash-file__text" role="region" aria-label={`Text of ${name}`} tabIndex={0}>
      {file.size > TEXT_BYTES && (
        <p className="orrery-text-caption orrery-muted">
          {`The first ${bytes(TEXT_BYTES)} of ${bytes(file.size)}. Download the file for the rest.`}
        </p>
      )}
      <pre className="orrery-text-mono-log">{plain(text)}</pre>
    </div>
  );
}

function FileCard({ file }: { file: DashboardFile }): JSX.Element {
  const name = plain(file.name) || "file";
  const card = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [lost, setLost] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [still, setStill] = useState(
    () => MAY_MOVE.includes(file.mediaType) && matchMedia("(prefers-reduced-motion: reduce)").matches,
  );
  /** The button that was pressed goes away: focus stays on the file it was in. */
  const press = (act: () => void) => () => {
    card.current?.focus();
    act();
  };
  const src = file.file && fileHref(file.file);
  const onRequest = file.preview !== undefined && ON_REQUEST.includes(file.preview);
  const media = { src, onError: () => setLost(true) };

  let frame: ReactNode;
  if (file.omitted !== undefined) frame = <Says>{`Not sent: ${plain(file.omitted)}.`}</Says>;
  else if (src === undefined || (onRequest && !open)) frame = undefined;
  else if (lost)
    frame = (
      <Says
        action={[
          "Try again",
          press(() => {
            setLost(false);
            setAttempt(attempt + 1);
          }),
        ]}
      >
        The file could not be reached, or this browser cannot show it.
      </Says>
    );
  else if (file.preview === "image")
    frame = still ? (
      <Says action={["Show moving picture", press(() => setStill(false))]}>
        Reduced motion is on, and this picture may move.
      </Says>
    ) : (
      <img key={attempt} className="orrery-file__picture" alt={name} loading="lazy" decoding="async" {...media} />
    );
  else if (file.preview === "video")
    frame = (
      <video
        key={attempt}
        className="orrery-file__video"
        aria-label={name}
        controls
        preload="metadata"
        playsInline
        {...media}
      />
    );
  else if (file.preview === "audio")
    frame = <audio key={attempt} className="orrery-file__audio" aria-label={name} controls preload="none" {...media} />;
  else if (file.preview === "text")
    // Another revision is another text: what was shown, and an answer still on its way, go at once.
    frame = <TextPreview key={`${attempt} ${file.revision}`} file={file} name={name} onLost={() => setLost(true)} />;

  return (
    <div
      ref={card}
      tabIndex={-1}
      className="orrery-file"
      role="group"
      aria-label={name}
      data-kind={file.omitted === undefined ? (file.preview ?? "other") : "other"}
    >
      <div className="orrery-file__bar">
        <div className="orrery-file__what">
          <span className="orrery-file__name orrery-truncate orrery-text-mono-id" title={name}>
            {name}
          </span>
          <span className="orrery-file__facts orrery-text-caption">
            <span className="orrery-truncate" title={plain(file.mediaType)}>
              {plain(file.mediaType)}
            </span>
            <span>{`\u00a0· ${bytes(file.size)}`}</span>
          </span>
        </div>
        {src !== undefined && onRequest && (
          <button
            type="button"
            className="orrery-btn orrery-btn--sm orrery-text-label"
            aria-expanded={open}
            onClick={() => setOpen(!open)}
          >
            {`${open ? "Hide" : "Show"} ${file.preview}`}
          </button>
        )}
        {src !== undefined && (
          // The name it is saved under is the one the daemon sends with it.
          <a className="orrery-btn orrery-btn--sm orrery-text-label" href={src} download="">
            Download
            <span className="orrery-visually-hidden">{` ${name}`}</span>
          </a>
        )}
      </div>
      <p className="orrery-dash-file__from orrery-dash-row__facts orrery-text-caption orrery-muted">
        {file.step && (
          <span>
            from <ObjectId id={file.step.stepRunId} kind="step" name={file.step.nodeId} />
          </span>
        )}
        {file.version !== undefined && <span>{`version ${file.version}`}</span>}
        {file.redacted && <span>protected values replaced</span>}
        <Time at={file.createdAt} />
      </p>
      {frame !== undefined && <div className="orrery-file__frame">{frame}</div>}
    </div>
  );
}

export function Files({ read }: { read: ReadState<FilesData> }): JSX.Element {
  const daemon = useContext(OnDaemon);
  const { shown } = read;
  return (
    <section className="orrery-dash-section" aria-labelledby="dash-run-files">
      <h2 id="dash-run-files" className="orrery-text-heading">
        Files
      </h2>
      {!shown ? (
        <Pending problem={read.problem} what="the files" />
      ) : (
        <Part part={shown.data.files} grant={PART_GRANTS.files.files}>
          {({ items, completeness }) =>
            items.length === 0 ? (
              <p className="orrery-text-body">
                This run has no deliverables, and no agent returned a picture or a recording.
              </p>
            ) : (
              <>
                {shown.held.files && <AsOf at={shown.asOf} held={shown.held.files} />}
                {daemon !== undefined && (
                  <p className="orrery-text-body">
                    The hub lists these files and does not hold them. Open this run on the machine itself to see or
                    download one.
                  </p>
                )}
                <ul className="orrery-dash-files" aria-label={counted(items.length, "file")}>
                  {items.map((file, i) => (
                    // The same file keeps its element, so a list read again does not stop what plays.
                    <li key={file.file ?? `${file.createdAt} ${file.name} ${i}`}>
                      <FileCard file={file} />
                    </li>
                  ))}
                </ul>
                {completeness === "truncated" && (
                  <p className="orrery-text-caption orrery-muted">More files than fit: only the newest are listed.</p>
                )}
              </>
            )
          }
        </Part>
      )}
    </section>
  );
}
