/**
 * What is drawn where a block cannot be: a kind this app does not know, a block past the
 * view's budget, or one that threw while drawing.
 *
 * One fixed sentence per reason, the app's own. Nothing from the node is drawn except, for
 * an unknown kind, the kind's own word, which the validator has already held to a short
 * lower-case identifier; it is set as machine text and is a text node like everything else.
 */
import type { JSX } from "react";
import { MachineText, textClass } from "../ui/index.js";

export type PlaceholderReason = "unknown-kind" | "failed" | "over-budget";

const SENTENCES: Readonly<Record<PlaceholderReason, string>> = {
  "unknown-kind": "This version of Orrery cannot draw this kind of block.",
  failed: "This block could not be drawn.",
  "over-budget": "This block is past what one view may hold, and is not drawn.",
};

export interface PlaceholderProps {
  reason: PlaceholderReason;
  /** The kind the node named, for `unknown-kind`. */
  kind?: string;
}

export function Placeholder({ reason, kind }: PlaceholderProps): JSX.Element {
  return (
    <p className={`orrery-agentui__placeholder ${textClass("caption")}`} data-placeholder={reason}>
      <span>{SENTENCES[reason]}</span>
      {reason === "unknown-kind" && kind !== undefined && <MachineText text={kind} />}
    </p>
  );
}
