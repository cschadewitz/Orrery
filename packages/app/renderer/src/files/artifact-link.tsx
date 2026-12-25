/**
 * An artifact somebody named by its id (#2541): a link that shows it in the docked panel where
 * files can be shown, and elsewhere the id as it always was. What is drawn is the id that is opened.
 */
import type { JSX } from "react";
import { useConnection } from "../chrome/use-connection.js";
import { ObjectId } from "../ui/index.js";
import { filesServed } from "./files-served.js";
import { openFile } from "./open-file.js";

export function ArtifactLink({
  artifactId,
  children = <ObjectId id={artifactId} />,
}: {
  artifactId: string;
  /** The id, as this place draws ids. */
  children?: JSX.Element;
}): JSX.Element {
  const served = filesServed(useConnection().methods, window.orrery.files);
  if (!served) return children;
  return (
    <button
      type="button"
      className="orrery-bare orrery-path"
      aria-label={`Open artifact ${artifactId}`}
      onClick={() => openFile({ ref: { kind: "artifact", artifactId } })}
    >
      {children}
    </button>
  );
}
