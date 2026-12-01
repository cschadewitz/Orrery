/**
 * One tools-and-skills checklist per scope (#1365): every catalog entry on one row, with what
 * this scope does with it. It replaces the eight selection lists a scope draws key by key
 * (`replace`, `enable`, `disable` and `available`, for MCP servers and for skills) and writes
 * the same keys: choosing a state sets that kind's selection object, and nothing is written
 * for a scope nobody changed.
 */
import type { JSX } from "react";
import { ConfigField, Menu, Text } from "../../ui/index.js";
import type { DocumentPath, EditIntent } from "./contracts.js";
import { isObject, pathLabel, sameValue } from "./collection-model.js";
import type { StructuredFormProps } from "./structured-form.js";

export type CapabilityKind = "mcpServers" | "skills";
export type CapabilityState = "inherit" | "on" | "off" | "available";

const KINDS: readonly { kind: CapabilityKind; noun: string }[] = [
  { kind: "mcpServers", noun: "MCP server" },
  { kind: "skills", noun: "Skill" },
];

const STATE_LABELS: Record<CapabilityState, string> = {
  inherit: "As inherited",
  on: "On",
  off: "Off",
  available: "Workflows may turn on",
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
export function capabilityState(selection: unknown, id: string): CapabilityState {
  const s = selectionOf(selection);
  if (s.available?.includes(id)) return "available";
  if (s.replace !== undefined) return s.replace.includes(id) ? "on" : "off";
  if (s.enable?.includes(id)) return "on";
  if (s.disable?.includes(id)) return "off";
  return "inherit";
}

/**
 * The selection after choosing `state` for `id`, or `undefined` when nothing is left in it.
 * Keys this control does not own, and the order of the ids it leaves alone, are kept.
 */
export function withCapabilityState(selection: unknown, id: string, state: CapabilityState): unknown {
  const base = isObject(selection) ? { ...selection } : {};
  const s = selectionOf(selection);
  const without = (list: string[] | undefined): string[] | undefined => list?.filter((entry) => entry !== id);
  const add = (list: string[] | undefined): string[] => [...(without(list) ?? []), id];
  const next: Selection = {
    ...(s.replace === undefined ? {} : { replace: without(s.replace) }),
    ...(s.enable === undefined ? {} : { enable: without(s.enable) }),
    ...(s.disable === undefined ? {} : { disable: without(s.disable) }),
    ...(s.available === undefined ? {} : { available: without(s.available) }),
  };
  if (state === "available") next.available = add(next.available);
  else if (s.replace !== undefined) {
    // A scope that lists its whole set stays a list: on is in it, off is not.
    if (state === "on") next.replace = add(next.replace);
  } else if (state === "on") next.enable = add(next.enable);
  else if (state === "off") next.disable = add(next.disable);
  for (const key of ["replace", "enable", "disable", "available"] as const) {
    const list = next[key];
    if (list === undefined) continue;
    // A list this choice emptied goes. An empty `replace` stays: it means "none of them".
    if (list.length === 0 && key !== "replace" && ids(base[key]).length > 0) delete base[key];
    else base[key] = list;
  }
  return Object.keys(base).length === 0 ? undefined : base;
}

export function CapabilityChecklist({ form }: { form: StructuredFormProps }): JSX.Element {
  const scope = isObject(form.value) ? form.value : {};
  const rows = KINDS.flatMap(({ kind, noun }) =>
    (form.referenceChoices?.([...form.path, kind, "enable", 0]) ?? []).map((id) => ({ kind, noun, id })),
  );
  const edit = (kind: CapabilityKind, id: string, state: CapabilityState): void => {
    const path: DocumentPath = [...form.path, kind];
    const next = withCapabilityState(scope[kind], id, state);
    if (sameValue(next, scope[kind])) return;
    const edits: EditIntent[] = next === undefined ? [{ kind: "remove", path }] : [{ kind: "set", path, value: next }];
    if (form.access(edits).allowed) form.onEdit(edits);
  };
  return (
    <div className="orca-config__section" role="group" aria-label={form.label}>
      <Text style="label-strong">{form.label}</Text>
      {rows.length === 0 ? (
        <Text style="caption">Nothing in the catalog yet. Add MCP servers and skills under Tools and skills.</Text>
      ) : (
        rows.map(({ kind, noun, id }) => {
          const state = capabilityState(scope[kind], id);
          const replacing = isObject(scope[kind]) && Array.isArray(scope[kind].replace);
          const choices = (["inherit", "on", "off", "available"] as const).filter(
            (choice) => !(replacing && choice === "inherit"),
          );
          return (
            <ConfigField key={`${kind}:${id}`} label={`${noun} ${id}`} path={pathLabel([...form.path, kind])}>
              {(control) => (
                <Menu
                  label={`${noun} ${id}`}
                  triggerProps={control}
                  items={choices.map((choice) => ({ id: choice, label: STATE_LABELS[choice] }))}
                  onChoose={(item) => edit(kind, id, item.id as CapabilityState)}
                >
                  {STATE_LABELS[state]}
                </Menu>
              )}
            </ConfigField>
          );
        })
      )}
    </div>
  );
}
