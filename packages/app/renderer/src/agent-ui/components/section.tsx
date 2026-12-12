/** `section`: a titled, labelled region holding children. */
import type { JSX } from "react";
import type { UiSectionNode } from "@orrery/protocol";
import { ViewSection } from "../../ui/index.js";
import type { KindProps } from "../kind.js";

export function SectionKind({ node, children }: KindProps<UiSectionNode>): JSX.Element {
  return <ViewSection title={node.title}>{children}</ViewSection>;
}
