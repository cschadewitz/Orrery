/**
 * The artifact panel's body when it is a file and not text (#2538): one version, two versions
 * side by side, and the switch for an SVG, which is a picture and text both.
 *
 * `FilePreview` does the showing. What is here is what only the panel knows: that an artifact's
 * id names one version of it, that a comparison is two of them, and that two pictures compared
 * are looked at in one size, so they share one control.
 */
import { useId, useState, type JSX, type ReactNode } from "react";
import type { ArtifactView } from "@orrery/protocol";
import { FilePreview, PictureSizeControl, fileKind, type PictureSize } from "../files/index.js";
import { textClass } from "../ui/index.js";

/** One version, by its id: a version's bytes never change, so its ref is all there is to open. */
function Preview({
  artifact,
  ...rest
}: {
  artifact: ArtifactView;
  pictureSize?: PictureSize;
  onUnsupported: () => void;
}): JSX.Element {
  return (
    <FilePreview
      file={{ kind: "artifact", artifactId: artifact.id }}
      name={artifact.name}
      mediaType={artifact.mediaType}
      size={artifact.size}
      {...rest}
    />
  );
}

export function ArtifactFile(props: { artifact: ArtifactView; onUnsupported: () => void }): JSX.Element {
  return (
    <div className="orrery-artifact__files">
      <Preview {...props} />
    </div>
  );
}

export interface ComparedSide {
  artifact: ArtifactView;
  /** What to show when this version is text: a name can hold a picture today and text before. */
  body?: ReactNode;
}

/** Two versions beside each other, the older choice on the left as the diff has it on top. */
export function ComparedArtifacts({
  sides,
  onUnsupported,
}: {
  sides: readonly [ComparedSide, ComparedSide];
  onUnsupported: () => void;
}): JSX.Element {
  const id = useId();
  const [size, setSize] = useState<PictureSize>("fit");
  const pictures = sides.some(({ artifact, body }) => body === undefined && fileKind(artifact.mediaType) === "image");
  return (
    <div className="orrery-artifact__files">
      {pictures && (
        <div className="orrery-artifact__size">
          <PictureSizeControl size={size} onChange={setSize} />
        </div>
      )}
      <div className="orrery-artifact__sides">
        {sides.map(({ artifact, body }) => (
          <figure
            key={artifact.version}
            className="orrery-artifact__side"
            aria-labelledby={`${id}-${artifact.version}`}
          >
            <figcaption id={`${id}-${artifact.version}`} className={`orrery-id ${textClass("mono-id")}`}>
              {`v${artifact.version}`}
            </figcaption>
            {body ?? <Preview artifact={artifact} pictureSize={size} onUnsupported={onUnsupported} />}
          </figure>
        ))}
      </div>
    </div>
  );
}

/** An SVG's two readings. The text is the raw body the panel always had. */
export function PictureOrText({
  asText,
  onChange,
}: {
  asText: boolean;
  onChange: (asText: boolean) => void;
}): JSX.Element {
  return (
    <div className="orrery-artifact__as">
      <div className="orrery-seg" role="group" aria-label="Show as">
        {[false, true].map((text) => (
          <button
            key={String(text)}
            type="button"
            className={`orrery-seg__btn ${textClass("label")}`}
            aria-pressed={asText === text}
            onClick={() => onChange(text)}
          >
            {text ? "Text" : "Picture"}
          </button>
        ))}
      </div>
    </div>
  );
}
