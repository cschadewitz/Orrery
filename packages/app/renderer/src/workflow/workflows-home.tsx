/**
 * The Workflows surface's two tabs (#1380): the workflows, and the prompt templates their steps
 * use. Each tab is a route (`orrery://workflows`, `orrery://prompts`), so the tabs are links through
 * the route table rather than local state, and a pasted URL lands on the same tab.
 *
 * The bar sits above whichever tab is showing; the tab below it keeps its own scrolling, in a
 * body bounded by the window.
 */
import type { JSX, ReactNode } from "react";
import { promptsUrl, workflowsUrl } from "../route-table.js";
import { textClass } from "../ui/index.js";

export type WorkflowsTab = "workflows" | "prompts";

export function WorkflowsHome({
  tab,
  onOpen,
  children,
}: {
  tab: WorkflowsTab;
  onOpen: (url: string) => void;
  children: ReactNode;
}): JSX.Element {
  return (
    <div className="orrery-wfhome">
      <div className="orrery-wfhome__tabs">
        <div className="orrery-seg" role="group" aria-label="Workflows view">
          {(
            [
              ["workflows", "Workflows", workflowsUrl()],
              ["prompts", "Prompts", promptsUrl()],
            ] as const
          ).map(([id, label, url]) => (
            <button
              key={id}
              type="button"
              className={`orrery-seg__btn ${textClass("label")}`}
              aria-pressed={tab === id}
              onClick={() => tab !== id && onOpen(url)}
            >
              {label}
            </button>
          ))}
        </div>
      </div>
      <div className="orrery-wfhome__body">{children}</div>
    </div>
  );
}
