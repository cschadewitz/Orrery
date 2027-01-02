/**
 * `FileView` — how one file looks in each state it can be in: the drawn half of `FilePreview`,
 * with no bridge in it, so the gallery at `#preview` can show every state.
 *
 * - **Nothing moves when the bytes arrive.** A picture's size is not known until it has loaded,
 *   so a picture and a video stand in a frame of one height from the first render, and the bar
 *   above it says what the caller already knew.
 * - **Nothing here runs or starts by itself.** A picture, SVG included, is only ever the `src` of
 *   an `img`, where a script does not run and a link is not followed. A recording waits for its
 *   play button. Under reduced motion a picture that may move waits for a button too.
 * - **A name, a type and a detail are somebody else's words.** They are text nodes and `title`s,
 *   cut at their end (docs/design/RULES.md rule 15).
 * - **Every state that replaces the picture is one sentence**, and focus that was on what it
 *   replaced stays here (rule 10).
 * - **A newer version of a picture is drawn by the same element** (#2545), so nothing in the frame
 *   moves: not its size, nor how far it is scrolled. What is said about it is under the frame.
 */
import { useCallback, useEffect, useState, type JSX, type ReactNode } from "react";
import { Button, Text, bytesInWords, textClass, useKeepFocus } from "../ui/index.js";
import { fileKind, mayMove, type FileKind } from "./file-kind.js";
import { FileTextView } from "./file-text-view.js";
import { LastChecked } from "./last-checked.js";
import type { CurrentFile } from "./use-current-file.js";
import type { DragHandlers } from "./use-file-actions.js";
import type { FileOpening } from "./use-file.js";

/** How long a file may take before the frame says it is loading: a cached one never does. */
export const LOADING_AFTER_MS = 400;

/** The whole picture inside the frame, or one image pixel to one CSS pixel, scrolled. */
export type PictureSize = "fit" | "actual";

const PICTURE_SIZES: readonly { id: PictureSize; label: string }[] = [
  { id: "fit", label: "Fit" },
  { id: "actual", label: "Actual size" },
];

export function PictureSizeControl({
  size,
  onChange,
}: {
  size: PictureSize;
  onChange: (size: PictureSize) => void;
}): JSX.Element {
  return (
    <div className="orrery-seg" role="group" aria-label="Picture size">
      {PICTURE_SIZES.map(({ id, label }) => (
        <button
          key={id}
          type="button"
          className={`orrery-seg__btn ${textClass("label")}`}
          aria-pressed={id === size}
          onClick={() => onChange(id)}
        >
          {label}
        </button>
      ))}
    </div>
  );
}

export interface FileViewProps {
  /** What the caller knows before the file is opened. The daemon's own answer replaces it. */
  name: string;
  mediaType: string;
  size?: number;
  opening: FileOpening;
  /** The element could not load this address. */
  onLost: (url: string) => void;
  onRetry: () => void;
  /** The person asked for reduced motion, so a picture that may move waits for its button. */
  reducedMotion: boolean;
  /** Set when the caller draws one `PictureSizeControl` for several pictures; none is drawn here. */
  pictureSize?: PictureSize;
  /** The file is text: its body, or how far reading it has come. */
  text?: ReactNode;
  reading?: "reading" | "failed" | undefined;
  /** What a person can do with the file (`file-action-row.tsx`), under its name. */
  actions?: ReactNode;
  /** A picture can be dragged out by itself. Without this the browser drags its address. */
  pictureDrag?: DragHandlers | undefined;
  /** The file is kept current while its run works (`use-current-file.ts`). */
  current?: CurrentFile | undefined;
}

export function FileView({
  opening,
  onLost,
  onRetry,
  reducedMotion,
  pictureSize,
  actions,
  pictureDrag,
  text,
  reading,
  current,
  ...known
}: FileViewProps): JSX.Element {
  const { name, mediaType, size } = opening.state === "ready" ? opening : known;
  const kind = fileKind(mediaType);
  const [chosen, setChosen] = useState<PictureSize>("fit");
  const [loaded, setLoaded] = useState<string>();
  const [moving, setMoving] = useState<string>();
  const keep = useKeepFocus<HTMLDivElement>();

  const { ref } = keep;
  const watch = current?.watch;
  const root = useCallback(
    (element: HTMLDivElement | null) => {
      ref.current = element;
      watch?.(element);
    },
    [ref, watch],
  );

  const url = opening.state === "ready" ? opening.url : undefined;
  const followed = opening.state === "ready" ? current?.text : undefined;
  /* The version this began with: a newer one is the same picture to whatever was chosen for it. */
  const first = opening.state === "ready" ? (opening.first ?? opening) : undefined;
  /* Allowed for these bytes, so opening the same file again does not ask again. */
  const still =
    opening.state === "ready" &&
    kind === "image" &&
    reducedMotion &&
    mayMove(mediaType) &&
    moving !== first?.contentHash;
  const loading =
    opening.state === "opening" ||
    reading === "reading" ||
    (kind === "image" && !still && first !== undefined && loaded !== first.url) ||
    (followed !== undefined && followed.end === undefined && !followed.failed);
  const late = useLate(loading);

  const shownSize = pictureSize ?? chosen;
  const scrolls = kind === "image" && shownSize === "actual" && url !== undefined && !still;
  const pictureComing = opening.state === "opening" || opening.state === "ready";
  const facts = [
    ...(size === undefined ? [] : [bytesInWords(size)]),
    ...(opening.state === "ready" && opening.redacted ? ["protected values replaced"] : []),
    ...(size !== undefined && followed?.end !== undefined && followed.end.before > 0
      ? [`its last ${bytesInWords(size - followed.end.before)} shown`]
      : []),
  ];

  let content: ReactNode;
  if (opening.state === "omitted" || opening.state === "not-permitted") content = <Says>{opening.detail}</Says>;
  else if (opening.state === "failed") {
    content = (
      <Says action={{ label: "Try again", onClick: onRetry }}>
        {opening.error === undefined
          ? UNLOADED[kind]
          : (REFUSED[opening.error.code] ?? "The file could not be reached.")}
      </Says>
    );
  } else if (opening.state === "ready" && still) {
    content = (
      <Says action={{ label: "Show moving picture", onClick: () => setMoving(first?.contentHash) }}>
        Reduced motion is on, and this picture may move.
      </Says>
    );
  } else if (reading === "failed") {
    content = <Says action={{ label: "Try again", onClick: onRetry }}>{UNLOADED.other}</Says>;
  } else if (reading === "reading" || (opening.state === "opening" && mediaType === "")) {
    // Text on its way; or the caller has only a name, so what this will be is not known yet.
    content = late ? <Says>Loading the file</Says> : undefined;
  } else if (followed !== undefined) {
    const { end, failed, ...rest } = followed;
    if (failed) content = <Says action={{ label: "Try again", onClick: onRetry }}>{UNLOADED.other}</Says>;
    else if (end === undefined) content = late && <Says>Loading the file</Says>;
    else content = <FileTextView name={name} end={end} {...rest} />;
  } else if (kind !== "other") {
    content = (
      <>
        {late && <Says>Loading the file</Says>}
        {first !== undefined && kind === "image" && (
          <img
            key={first.url}
            className="orrery-file__picture"
            src={url}
            alt={name}
            {...(loaded === first.url ? {} : { "data-loading": true })}
            {...pictureDrag}
            onLoad={() => setLoaded(first.url)}
            onError={() => url !== undefined && onLost(url)}
          />
        )}
        {/* The platform's own controls, less their download: it would save the file under its
            address, which is a random token. */}
        {url !== undefined && kind === "video" && (
          <video
            key={url}
            className="orrery-file__video"
            src={url}
            aria-label={name}
            controls
            controlsList="nodownload"
            preload="metadata"
            onError={() => onLost(url)}
          />
        )}
        {url !== undefined && kind === "audio" && (
          <audio
            key={url}
            className="orrery-file__audio"
            src={url}
            aria-label={name}
            controls
            controlsList="nodownload"
            preload="metadata"
            onError={() => onLost(url)}
          />
        )}
      </>
    );
  }

  return (
    <div
      {...keep}
      ref={root}
      className="orrery-file"
      role="group"
      aria-label={name}
      data-kind={text === undefined && followed === undefined ? kind : "text"}
    >
      <div className="orrery-file__bar">
        <div className="orrery-file__what">
          <span className={`orrery-file__name orrery-truncate ${textClass("mono-id")}`} title={name}>
            {name}
          </span>
          <span className={`orrery-file__facts ${textClass("caption")}`}>
            <span className="orrery-truncate" title={mediaType}>
              {mediaType}
            </span>
            {facts.map((fact) => (
              <span key={fact}>{`\u00a0· ${fact}`}</span>
            ))}
          </span>
        </div>
        {kind === "image" && pictureComing && pictureSize === undefined && (
          <PictureSizeControl size={chosen} onChange={setChosen} />
        )}
      </div>
      {opening.state === "ready" && opening.lastChecked !== undefined && <LastChecked at={opening.lastChecked} />}
      {actions}
      {text}
      {(kind !== "other" || content !== undefined) && (
        <div
          className="orrery-file__frame"
          data-size={shownSize}
          /* A picture larger than the frame is reached with the arrow keys. */
          {...(scrolls ? { tabIndex: 0, role: "group", "aria-label": `${name}, actual size` } : {})}
        >
          {content}
        </div>
      )}
      {current?.note !== undefined && (
        <div className="orrery-file__current">
          <Text style="caption" as="p">
            {current.note}
          </Text>
          {current.showNewer !== undefined && (
            <Button size="sm" onClick={current.showNewer}>
              Newer version
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

/** The address did not load: a lost connection and bytes the app cannot read look the same here. */
const UNLOADED: Readonly<Record<FileKind, string>> = {
  image: "The file could not be reached, or it is not a picture this app can show.",
  audio: "The file could not be reached, or this app cannot play it.",
  video: "The file could not be reached, or this app cannot play it.",
  other: "The file could not be reached.",
};

/**
 * What a refusal means to the person who opened the file (#2541). The daemon says "not there" for
 * everything it does not serve, so these name no reason it did not give.
 */
const REFUSED: Readonly<Record<string, string | undefined>> = {
  FILE_NOT_FOUND: "There is no such file in this run's workspace.",
  FILE_CHANGED: "The file is being written. Try again when that is done.",
  NOT_SUPPORTED: "Orrery can't read the files in this run's folder. That works only on a Linux machine it can reach.",
  AUTH_FORBIDDEN: "This app's credential may not read this file.",
};

/** One sentence where the file would have been, and the one thing to do about it, if any. */
function Says({
  children,
  action,
}: {
  children: string;
  action?: { label: string; onClick: () => void };
}): JSX.Element {
  return (
    <div className="orrery-file__says" role="status">
      <Text style="label" as="p">
        {children}
      </Text>
      {action !== undefined && (
        <Button size="sm" onClick={action.onClick}>
          {action.label}
        </Button>
      )}
    </div>
  );
}

/** Whether `waiting` has gone on long enough to say so. */
function useLate(waiting: boolean): boolean {
  const [late, setLate] = useState(false);
  useEffect(() => {
    if (!waiting) return;
    const timer = setTimeout(() => setLate(true), LOADING_AFTER_MS);
    return () => {
      clearTimeout(timer);
      setLate(false);
    };
  }, [waiting]);
  return waiting && late;
}
