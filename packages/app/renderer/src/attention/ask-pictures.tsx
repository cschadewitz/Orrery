/**
 * The pictures and recordings an approval is about, in one short strip just before its options
 * (#2541). Pressing one shows it in the docked panel; the card stays where it is.
 *
 * **The options never move under a person's hand.** The strip has its whole height the first time
 * the card is drawn, so nothing it finds out later pushes them down:
 *
 * - a gate says itself which artifacts it is about, so a gate with no picture has no strip;
 * - an agent's own ask does not say what the agent has returned so far. The strip's place is kept
 *   while that is read, and says so in words when there is nothing to put in it.
 */
import { useEffect, useRef, useState, type CSSProperties, type JSX, type ReactNode, type Ref } from "react";
import type { OpenInputView } from "@orrery/protocol";
import { useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { MediaStrip, fileKind, filesServed, useSettledOnScreen, type StripFile } from "../files/index.js";
import { updatesOf } from "../step/line-buffer.js";
import { textClass } from "../ui/index.js";

/** Lines of output the strip is tall. */
const ROWS = 3;
/** How much of the step is looked through, from its end: one page of its log, the most a page holds. */
const LATEST_UPDATES = 500;

/** Nothing at all where files cannot be shown. A card is also drawn in places with no bridge. */
const Served = ({ children }: { children: ReactNode }): ReactNode =>
  filesServed(useConnection().methods, window.orrery.files) ? children : null;
const hasBridge = (): boolean => window.orrery?.files !== undefined;

/** For a gate: those of its artifacts there is something to see or hear of. Its chips name them all. */
export function ArtifactPictures({ input }: { input: OpenInputView }): JSX.Element | null {
  const pictures = input.artifacts.filter(({ mediaType }) => fileKind(mediaType) !== "other");
  if (!hasBridge() || pictures.length === 0) return null;
  return (
    <Served>
      <Place>
        <MediaStrip
          rows={ROWS}
          files={pictures.map(({ id, name, version, mediaType, size }) => ({
            ref: { kind: "artifact", artifactId: id },
            name: `${name}@v${version}`,
            mediaType,
            size,
          }))}
        />
      </Place>
    </Served>
  );
}

/** For an agent's own ask: what the asking step's tools have returned, the newest first. */
export function StepPictures({ input }: { input: OpenInputView }): JSX.Element | null {
  if (!hasBridge()) return null;
  return (
    <Served>
      <ReadPictures runId={input.runId} stepRunId={input.stepRunId} />
    </Served>
  );
}

/** As tall as the strip, with or without one. */
const Place = ({ children, place }: { children?: ReactNode; place?: Ref<HTMLDivElement> }): JSX.Element => (
  <div
    ref={place}
    className={`orrery-card__pictures ${textClass("caption")}`}
    style={{ "--strip-rows": ROWS } as CSSProperties}
    role="group"
    aria-label="Pictures and recordings"
  >
    {children}
  </div>
);

function ReadPictures({ runId, stepRunId }: { runId: string; stepRunId: string }): JSX.Element {
  const place = useRef<HTMLDivElement>(null);
  const onScreen = useSettledOnScreen(place);
  /* Read again after a reconnection: the read may have been what failed. */
  const generation = useSubscriptionGeneration();
  const [read, setRead] = useState<readonly StripFile[] | "failed">();
  /* What the daemon said of the latest one it left out: "no pictures" would hide that there was one. */
  const [omitted, setOmitted] = useState<string>();

  useEffect(() => {
    if (!onScreen) return;
    let wanted = true;
    void window.orrery.runs
      .events({ runId, stepRunId, types: ["agent.update"], before: Number.MAX_SAFE_INTEGER, limit: LATEST_UPDATES })
      .then((answer) => {
        if (!wanted) return;
        if (!answer.ok) return setRead((before) => before ?? "failed");
        /* An update that repeats a picture has a new id for the same bytes, so bytes tell them apart. */
        const updates = updatesOf(answer.result.events).map(({ update }) => update);
        const media = updates.flatMap((update) => update.media ?? []);
        setOmitted(updates.flatMap((update) => update.mediaOmitted ?? []).at(-1)?.detail);
        const found = new Map(media.reverse().map((file) => [file.contentHash, file]));
        setRead(
          [...found.values()].map(({ id, name, mediaType, size }) => ({
            ref: { kind: "media", runId, mediaId: id },
            name,
            mediaType,
            size,
          })),
        );
      });
    return () => void (wanted = false);
  }, [onScreen, generation, runId, stepRunId]);

  return (
    <Place place={place}>
      {read === "failed"
        ? "The pictures this step returned could not be read."
        : read?.length === 0
          ? (omitted ?? "This step's latest output has no pictures or recordings.")
          : read !== undefined && <MediaStrip files={read} rows={ROWS} />}
    </Place>
  );
}
