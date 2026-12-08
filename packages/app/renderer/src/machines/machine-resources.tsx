/**
 * The focused machine's resources on the Machines surface (#492): CPU, memory, swap, disk and
 * temp headroom, and the Orrery work behind them, as the daemon observed its own machine.
 * Words come from `resource-lines.ts`; reads from `use-host-resources.ts`. Advisory only: it
 * shows what was measured and the shared warnings, never a "safe to launch" verdict.
 */
import type { JSX } from "react";
import { Button, Text, textClass } from "../ui/index.js";
import { seconds, warningText } from "../resources/resource-model.js";
import { RESOURCE_NOTE, RESOURCES_OFF, resourceLines } from "./resource-lines.js";
import type { HostResourcesRead } from "./use-host-resources.js";

export function MachineResources({ resources }: { resources: HostResourcesRead }): JSX.Element {
  if (resources.state === "off")
    return (
      <div className="orrery-machine__group">
        <Text style="eyebrow" as="h3" className="orrery-machine__group-head">
          Resources
        </Text>
        <Text style="caption" as="p" className="orrery-machine__hint">
          {RESOURCES_OFF}
        </Text>
      </div>
    );
  const { snapshot, failed, reading, check } = resources;
  const lines = snapshot ? resourceLines(snapshot) : [];
  return (
    <div className="orrery-machine__group">
      <Text style="eyebrow" as="h3" className="orrery-machine__group-head">
        Resources
      </Text>
      {snapshot === undefined ? (
        <Text style="caption" as="p" className="orrery-machine__hint">
          {failed ? "The daemon did not answer with a reading. Capacity is unknown." : "Reading…"}
        </Text>
      ) : (
        <>
          <ul className="orrery-machine__list" aria-label="Resources">
            {lines.map((row) => (
              <li key={row.key} className="orrery-machine__row">
                <span className={`${textClass("body")} orrery-machine__resource-label orrery-truncate`}>
                  {row.label}
                </span>
                <Text
                  style="caption"
                  className={`orrery-machine__question orrery-truncate${row.observed ? "" : " orrery-machine__unknown"}`}
                  title={row.text}
                >
                  {row.text}
                </Text>
              </li>
            ))}
          </ul>
          {snapshot.warnings.length > 0 && (
            <ul className="orrery-machine__warnings" aria-label="Resource warnings">
              {snapshot.warnings.map((warning) => (
                <li key={`${warning.code}-${warning.metric}`}>
                  <Text style="caption">{warningText(warning)}</Text>
                </li>
              ))}
            </ul>
          )}
        </>
      )}
      <Text style="caption" as="p" className="orrery-machine__hint">
        {RESOURCE_NOTE}
      </Text>
      <div className="orrery-machine__facts">
        <Text style="caption">
          {snapshot === undefined
            ? "No reading yet"
            : `${failed ? "Last known reading" : "Read"} ${seconds(snapshot.ageMs)} ago`}
        </Text>
        <Button
          size="sm"
          tone="ghost"
          onClick={check}
          disabled={reading}
          {...(reading ? { disabledReason: "Reading" } : {})}
        >
          {reading ? "Reading…" : "Check again"}
        </Button>
      </div>
    </div>
  );
}
