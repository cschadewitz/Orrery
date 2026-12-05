/**
 * `orrery://config/agents/<id>` (#1369): land the Config form on one agent's entry, at its
 * command, which is what an agent card's "Check its command" is for.
 *
 * The form draws `agents` as one entry per agent, each a set of `ConfigField`s whose path
 * (`agents[2].id`, `agents[2].command`) is printed beside its label, so the entry is found the
 * way a person finds it: the `agents[N].id` field whose value is the agent's id. Then the
 * `agents[N].command` control is scrolled to the middle and focused, or the id's when the form
 * draws no command field. Any `<details>` it sits in is opened first.
 *
 * The form arrives after the configuration is read, so this watches the surface until the
 * entry is there, for a bounded while, and stops at the first landing. `request` is the route
 * object, a new one per navigation, so the same link followed twice lands twice.
 */
import { useEffect } from "react";

const PATIENCE_MS = 10_000;

/** The control a `ConfigField` with this exact path wraps, under `root`. */
function controlAt(root: ParentNode, path: string): HTMLElement | undefined {
  for (const label of root.querySelectorAll<HTMLElement>(".orrery-field__path")) {
    if (label.title !== path) continue;
    const control = label.closest(".orrery-field")?.querySelector<HTMLElement>("input, select, textarea");
    if (control) return control;
  }
  return undefined;
}

/** The agent's entry index, read from the `agents[N].id` fields the form has drawn. */
function entryIndex(root: ParentNode, agentId: string): number | undefined {
  for (const label of root.querySelectorAll<HTMLElement>(".orrery-field__path")) {
    const match = /^agents\[(\d+)\]\.id$/.exec(label.title);
    if (!match) continue;
    const control = label.closest(".orrery-field")?.querySelector<HTMLInputElement>("input");
    if (control?.value === agentId) return Number(match[1]);
  }
  return undefined;
}

function land(agentId: string): boolean {
  const root = document.querySelector('[data-surface="config"]');
  if (!root) return false;
  const index = entryIndex(root, agentId);
  if (index === undefined) return false;
  const target = controlAt(root, `agents[${index}].command`) ?? controlAt(root, `agents[${index}].id`);
  if (!target) return false;
  for (let open = target.closest("details"); open; open = open.parentElement?.closest("details") ?? null)
    open.open = true;
  target.scrollIntoView?.({ block: "center" });
  target.focus({ preventScroll: true });
  return true;
}

export function useAgentEntryLanding(request: { agentId: string } | undefined): void {
  useEffect(() => {
    if (request === undefined) return;
    if (land(request.agentId)) return;
    const observer = new MutationObserver(() => {
      if (land(request.agentId)) stop();
    });
    const timer = setTimeout(() => stop(), PATIENCE_MS);
    function stop() {
      observer.disconnect();
      clearTimeout(timer);
    }
    observer.observe(document.body, { childList: true, subtree: true });
    return stop;
  }, [request]);
}
