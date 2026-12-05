/**
 * One tools-and-skills checklist per scope (#1365): every catalog entry on one row, with what
 * this scope does with it. It replaces the eight selection lists a scope draws key by key
 * (`replace`, `enable`, `disable` and `available`, for MCP servers and for skills) and writes
 * the same keys: choosing a state sets that kind's selection object, and nothing is written
 * for a scope nobody changed.
 */
import type { JSX } from "react";
import { ConfigField, Menu, Text, textClass } from "../../ui/index.js";
import type { DocumentPath, EditIntent } from "./contracts.js";
import { isObject, pathLabel, sameValue } from "./collection-model.js";
import type { StructuredFormProps } from "./structured-form.js";

export type CapabilityKind = "mcpServers" | "skills";

const KINDS: readonly { kind: CapabilityKind; noun: string }[] = [
  { kind: "mcpServers", noun: "MCP server" },
  { kind: "skills", noun: "Skill" },
];

/**
 * What a scope does with one entry, on two separate axes, as the resolver reads them
 * (`resolveCapabilities` in `@orrery/core`): whether the scope turns it on or off (`replace`,
 * `enable`, `disable`), and whether it lets a workflow turn it on (`available`). They combine:
 * an entry can be on and also open to workflows, and an agent's `available` leaves an entry
 * the workspace turned on still on.
 */
export type CapabilityState = "inherit" | "on" | "off";
export interface CapabilitySetting {
  state: CapabilityState;
  /** Listed under `available`: workflows and steps may turn it on for this scope's agents. */
  available: boolean;
}

const STATE_LABELS: Record<CapabilityState, string> = {
  inherit: "As inherited",
  on: "On",
  off: "Off",
};

type Selection = { [K in "replace" | "enable" | "disable" | "available"]?: string[] | undefined };

const ids = (value: unknown): string[] =>
  Array.isArray(value) ? value.filter((id): id is string => typeof id === "string") : [];

function selectionOf(value: unknown): Selection {
  if (!isObject(value)) return {};
  const out: Selection = {};
  for (const key of ["replace", "enable", "disable", "available"] as const)
    if (Array.isArray(value[key])) out[key] = ids(value[key]);
  return out;
}

/** What a selection does with one entry. Under `replace`, an entry not listed is off. */
export function capabilitySetting(selection: unknown, id: string): CapabilitySetting {
  const s = selectionOf(selection);
  const available = s.available?.includes(id) ?? false;
  if (s.replace !== undefined) return { state: s.replace.includes(id) ? "on" : "off", available };
  if (s.enable?.includes(id)) return { state: "on", available };
  if (s.disable?.includes(id)) return { state: "off", available };
  return { state: "inherit", available };
}

/** Whether an entry is on after a scope, given whether it was on before it. */
export function activeAfter(selection: unknown, id: string, before: boolean): boolean {
  const { state } = capabilitySetting(selection, id);
  return state === "inherit" ? before : state === "on";
}

/** Write `next` into `base`, dropping a list this choice emptied. An empty `replace` stays. */
function written(selection: unknown, next: Selection): unknown {
  const base = isObject(selection) ? { ...selection } : {};
  for (const key of ["replace", "enable", "disable", "available"] as const) {
    const list = next[key];
    if (list === undefined) continue;
    if (list.length === 0 && key !== "replace" && ids(base[key]).length > 0) delete base[key];
    else base[key] = list;
  }
  return Object.keys(base).length === 0 ? undefined : base;
}

/**
 * The selection after choosing `state` for `id`, or `undefined` when nothing is left in it.
 * Its `available` listing is kept, except that choosing Off outside `replace` takes it out:
 * the resolver refuses an entry both disabled and available. Keys this control does not
 * own, and the order of the ids it leaves alone, are kept.
 */
export function withCapabilityState(selection: unknown, id: string, state: CapabilityState): unknown {
  const s = selectionOf(selection);
  const without = (list: string[] | undefined): string[] | undefined => list?.filter((entry) => entry !== id);
  const add = (list: string[] | undefined): string[] => [...(without(list) ?? []), id];
  const next: Selection = {
    ...(s.replace === undefined ? {} : { replace: without(s.replace) }),
    ...(s.enable === undefined ? {} : { enable: without(s.enable) }),
    ...(s.disable === undefined ? {} : { disable: without(s.disable) }),
    ...(s.available === undefined ? {} : { available: s.available }),
  };
  if (s.replace !== undefined) {
    // A scope that lists its whole set stays a list: on is in it, off is not.
    if (state === "on") next.replace = add(next.replace);
  } else if (state === "on") next.enable = add(next.enable);
  else if (state === "off") {
    next.disable = add(next.disable);
    if (s.available !== undefined) next.available = without(s.available);
  }
  return written(selection, next);
}

/**
 * The selection after letting workflows turn `id` on, or no longer letting them. Allowing it
 * takes an explicit Off away (outside `replace`), which the resolver would refuse beside it.
 */
export function withAvailable(selection: unknown, id: string, available: boolean): unknown {
  const s = selectionOf(selection);
  const without = (list: string[] | undefined): string[] | undefined => list?.filter((entry) => entry !== id);
  const next: Selection = { available: available ? [...(without(s.available) ?? []), id] : without(s.available) };
  if (available && s.disable !== undefined) next.disable = without(s.disable);
  if (next.available === undefined) delete next.available;
  return written(selection, next);
}

export function CapabilityChecklist({ form }: { form: StructuredFormProps }): JSX.Element {
  const scope = isObject(form.value) ? form.value : {};
  /* An agent's scope inherits the workspace's: what "As inherited" means is said on the row. */
  const agentScope = form.path[0] === "agents";
  const workspace = (() => {
    const document = form.document;
    if (!agentScope || !isObject(document) || !isObject(document.capabilities)) return {};
    return isObject(document.capabilities.workspace) ? document.capabilities.workspace : {};
  })();
  const rows = KINDS.flatMap(({ kind, noun }) =>
    (form.referenceChoices?.([...form.path, kind, "enable", 0]) ?? []).map((id) => ({ kind, noun, id })),
  );
  const write = (kind: CapabilityKind, next: unknown): void => {
    const path: DocumentPath = [...form.path, kind];
    if (sameValue(next, scope[kind])) return;
    const edits: EditIntent[] = next === undefined ? [{ kind: "remove", path }] : [{ kind: "set", path, value: next }];
    if (form.access(edits).allowed) form.onEdit(edits);
  };
  return (
    <div className="orrery-config__section" role="group" aria-label={form.label}>
      <Text style="label-strong">{form.label}</Text>
      {rows.length > 0 && (
        <Text style="caption">
          {agentScope
            ? "Allowing workflows here grants it at this agent. Left unticked, a workflow may still turn on an entry the workspace allows or one that is already on."
            : "Allowing workflows here grants it for every agent. Left unticked, a workflow may still turn on an entry that is on, or one an agent allows."}
        </Text>
      )}
      {rows.length === 0 ? (
        <Text style="caption">Nothing in the catalog yet. Add MCP servers and skills under Tools and skills.</Text>
      ) : (
        rows.map(({ kind, noun, id }) => {
          const setting = capabilitySetting(scope[kind], id);
          const inherited = agentScope && activeAfter(workspace[kind], id, false) ? "On" : "Off";
          const label = (state: CapabilityState): string =>
            state === "inherit" ? `${STATE_LABELS.inherit} (${inherited})` : STATE_LABELS[state];
          const replacing = isObject(scope[kind]) && Array.isArray(scope[kind].replace);
          const choices = (["inherit", "on", "off"] as const).filter((choice) => !(replacing && choice === "inherit"));
          return (
            <div key={`${kind}:${id}`} className="orrery-config__capability-row">
              <ConfigField label={`${noun} ${id}`} path={pathLabel([...form.path, kind])}>
                {(control) => (
                  <Menu
                    label={`${noun} ${id}`}
                    triggerProps={control}
                    items={choices.map((choice) => ({ id: choice, label: label(choice) }))}
                    onChoose={(item) => write(kind, withCapabilityState(scope[kind], id, item.id as CapabilityState))}
                  >
                    {label(setting.state)}
                  </Menu>
                )}
              </ConfigField>
              <label className={textClass("caption")}>
                <input
                  type="checkbox"
                  checked={setting.available}
                  onChange={(event) => write(kind, withAvailable(scope[kind], id, event.target.checked))}
                />
                {`Allow workflows to turn on ${kind === "skills" ? "skill" : noun} ${id} here`}
              </label>
            </div>
          );
        })
      )}
    </div>
  );
}
