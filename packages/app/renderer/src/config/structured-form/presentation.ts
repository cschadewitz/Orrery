/**
 * How the settings form presents each configuration key (#1362, #1367).
 *
 * The labels, tiers, groups and help are one description shared by every client
 * (`CONFIG_PRESENTATION` in `@orrery/protocol`). The daemon sends each key's on the form schema
 * (`shape.presentation`, protocol 2.35), and the form prefers that; this table is what it
 * reads for a daemon one minor older. The one thing kept here is which of the app's own
 * controls edits a key whole (`control`), since that names this app's widgets.
 */
import {
  CONFIG_PRESENTATION,
  CONFIG_PRESENTATION_GROUPS,
  configChildSpelling,
  configPresentationFor,
  needsOwnConfigPresentation,
  type ConfigFieldPresentation,
  type ConfigPresentationTier,
} from "@orrery/protocol";
import type { DocumentPath, FieldShape } from "./contracts.js";

export type PresentationTier = ConfigPresentationTier;
/**
 * A group's id. Open-ended: a newer daemon may send a group this app has no entry for, and the
 * form still draws it, under `groupLabel`'s fallback (#1367).
 */
export type PresentationGroup = string;

export interface FieldPresentation extends Omit<ConfigFieldPresentation, "group" | "drawnIn"> {
  readonly group?: PresentationGroup;
  readonly drawnIn?: PresentationGroup;
  /** A control that edits the whole key at once in place of its keys one by one (#1365). */
  readonly control?: "capabilities" | "role-overrides" | "permissions-link" | "agent-arguments";
}

export const PRESENTATION_GROUPS = CONFIG_PRESENTATION_GROUPS;

/**
 * What a group is called on screen. A group this app does not know (sent by a newer daemon) is
 * named from its id in words, "experimental-flags" as "Experimental flags", rather than failing.
 */
export function groupLabel(group: PresentationGroup): string {
  if (Object.hasOwn(PRESENTATION_GROUPS, group))
    return PRESENTATION_GROUPS[group as keyof typeof PRESENTATION_GROUPS].label;
  const words = group
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/[-_.\s]+/g, " ")
    .trim()
    .toLowerCase();
  return words === "" ? "Other settings" : words[0]!.toUpperCase() + words.slice(1);
}

/** The app's own controls, by the key each edits whole (#1365). */
const CONTROLS: Readonly<Record<string, NonNullable<FieldPresentation["control"]>>> = {
  "agents[].permissions": "permissions-link",
  // Withheld, so drawn only by this write-only control (#1364).
  "agents[].args": "agent-arguments",
  "agents[].capabilities": "capabilities",
  "capabilities.workspace": "capabilities",
  roles: "role-overrides",
};

export const PRESENTATION: Readonly<Record<string, FieldPresentation>> = Object.fromEntries(
  Object.entries(CONFIG_PRESENTATION).map(([spelling, entry]) => {
    const control = CONTROLS[spelling];
    return [spelling, control === undefined ? entry : { ...entry, control }];
  }),
);

/**
 * A key's presentation with what the daemon sent for it (#1367) over the shared table: the
 * daemon's label, tier, group and help win, and the app's control stays.
 */
export function withWirePresentation(
  entry: FieldPresentation | undefined,
  shape: FieldShape,
): FieldPresentation | undefined {
  const wire = shape.presentation;
  if (wire === undefined) return entry;
  return {
    ...entry,
    label: wire.label,
    tier: wire.tier,
    ...(wire.group === undefined ? {} : { group: wire.group }),
    ...(wire.help === undefined ? {} : { help: wire.help }),
  };
}

export const childSpelling = configChildSpelling;

/**
 * The presentation of a key, or `undefined` when it has none. An array item or record value
 * without an entry is its container; anything under a hidden key is hidden with it.
 */
export const presentationFor = (
  spelling: string,
  table: Readonly<Record<string, FieldPresentation>> = PRESENTATION,
): FieldPresentation | undefined => configPresentationFor(spelling, table);

/** Whether a key needs its own entry: it is not an item, a value or under a hidden key. */
export const needsOwnPresentation = (
  spelling: string,
  table: Readonly<Record<string, FieldPresentation>> = PRESENTATION,
): boolean => needsOwnConfigPresentation(spelling, table);

/** Every key a shape describes, by spelling: the input the classification test walks. */
export function shapeSpellings(shape: FieldShape, spelling = ""): string[] {
  const out = [spelling];
  if (shape.kind === "object")
    for (const [key, field] of Object.entries(shape.fields))
      out.push(...shapeSpellings(field, childSpelling(spelling, "field", key)));
  if (shape.kind === "array") out.push(...shapeSpellings(shape.item, childSpelling(spelling, "item")));
  if (shape.kind === "record") out.push(...shapeSpellings(shape.value, childSpelling(spelling, "value")));
  if (shape.kind === "union")
    for (const branch of Object.values(shape.branches))
      if (branch.kind === "object")
        for (const [key, field] of Object.entries(branch.fields))
          out.push(...shapeSpellings(field, childSpelling(spelling, "field", key)));
  return [...new Set(out)];
}

/**
 * The spelling of a document path under `shape`, for errors and notes that carry only a path.
 * `undefined` when the path leaves what the shape describes.
 */
export function spellingOf(shape: FieldShape, path: DocumentPath, spelling = ""): string | undefined {
  if (path.length === 0) return spelling;
  const [head, ...rest] = path;
  if (shape.kind === "object" && typeof head === "string" && Object.hasOwn(shape.fields, head))
    return spellingOf(shape.fields[head]!, rest, childSpelling(spelling, "field", head));
  if (shape.kind === "array" && typeof head === "number")
    return spellingOf(shape.item, rest, childSpelling(spelling, "item"));
  if (shape.kind === "record" && typeof head === "string")
    return spellingOf(shape.value, rest, childSpelling(spelling, "value"));
  if (shape.kind === "union" && typeof head === "string")
    for (const branch of Object.values(shape.branches))
      if (branch.kind === "object" && Object.hasOwn(branch.fields, head))
        return spellingOf(branch.fields[head]!, rest, childSpelling(spelling, "field", head));
  return undefined;
}

/**
 * Groups not drawn while they hold nothing a person set (#1362): Hosts while only this computer
 * is listed (SSH hosts), Remote daemons while there are none. They are added in Edit YAML until then.
 */
export function emptyGroup(group: PresentationGroup, value: unknown): boolean {
  if (group === "hosts")
    return (
      value === undefined ||
      (Array.isArray(value) &&
        value.every(
          (host) => typeof host === "object" && host !== null && (host as { type?: unknown }).type === "local",
        ))
    );
  if (group === "remotes") return value === undefined || (Array.isArray(value) && value.length === 0);
  return false;
}

/** Milliseconds from the file as seconds for the form, and back. */
export const msToSeconds = (value: number): number => value / 1000;
export const secondsToMs = (value: number): number => Math.round(value * 1000);
