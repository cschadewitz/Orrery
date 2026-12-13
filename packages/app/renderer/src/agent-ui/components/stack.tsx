/** `stack`: children top to bottom. */
import type { JSX } from "react";
import type { UiStackNode } from "@orrery/protocol";
import { ViewStack } from "../../ui/index.js";
import type { KindProps } from "../kind.js";

export function StackKind({ children }: KindProps<UiStackNode>): JSX.Element {
  return <ViewStack>{children}</ViewStack>;
}
