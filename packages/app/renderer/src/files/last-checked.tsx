/**
 * The line over a file that opened from this computer because its daemon could not be asked
 * (#2546): that it was not asked, and when it last answered. `use-file.ts` takes it away once the
 * daemon has said it is still that file, and closes the file if it has not.
 *
 * The time is absolute: the app is not connected, and an age would read as if it were
 * (docs/design/40-connection-states.md).
 */
import type { JSX } from "react";
import { Text, Time, textClass } from "../ui/index.js";

export function LastChecked({ at }: { at: string }): JSX.Element {
  return (
    <div className={`orrery-file__checked ${textClass("caption")}`} role="status">
      <Text style="caption">{"Kept on this computer · last checked "}</Text>
      <Time at={new Date(at)} show="absolute" />
    </div>
  );
}
