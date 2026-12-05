/** Recursive #333 controls over injected rich metadata, with explicit absence and ordered edit batches. */
import { useEffect, useId, useLayoutEffect, useRef, useState, type JSX, type ReactNode } from "react";
import { Button, Card, ConfigField, Menu, Text, textClass } from "../../ui/index.js";
import type { DocumentPath, EditAccess, EditIntent, FieldError, FieldShape } from "./contracts.js";
import {
  childSpelling,
  emptyGroup,
  groupLabel,
  msToSeconds,
  presentationFor,
  secondsToMs,
  withWirePresentation,
  spellingOf,
  type FieldPresentation,
  type PresentationGroup,
} from "./presentation.js";
import { CapabilityChecklist } from "./capability-checklist.js";
import { RoleOverrides } from "./role-overrides.js";
import { PermissionsLink } from "./permissions-link.js";
import { AgentArguments } from "./agent-arguments.js";
import {
  initialValue,
  isObject,
  pathLabel,
  recordKeyError,
  samePath,
  sameValue,
  switchVariant,
} from "./collection-model.js";

export interface StructuredFormProps {
  shape: FieldShape;
  /** A read/projection for drawing only. Never a whole-document persistence payload. */
  value: unknown;
  path: DocumentPath;
  label: string;
  errors: readonly FieldError[];
  /** Denies unsupported lowering, frozen targets, revoked authority and policy edits. */
  access: (edits: readonly EditIntent[]) => EditAccess;
  onEdit: (edits: readonly EditIntent[]) => void;
  /** Integration owns stable row identity across ordered insert/remove/move operations. */
  rowKey: (path: DocumentPath, index: number) => string;
  onShowRaw?: (path: DocumentPath) => void;
  referenceChoices?: (path: DocumentPath) => readonly string[] | undefined;
  /** An action shown beside a list's add action, for the list at this path (the agents list's "Connect an agent", #1371). */
  addAction?: (path: DocumentPath) => ReactNode;
  /**
   * How each key is presented (#1362). Given, the form draws the short view: default keys with
   * their labels, advanced keys folded into named groups, hidden keys left in the file and named
   * where the file sets them. Absent, every key is drawn as it is named in the file.
   */
  presentation?: Readonly<Record<string, FieldPresentation>>;
  /** This node's key in `presentation` (see `presentation.ts`). The root is `""`. */
  spelling?: string;
  /** The group this node is drawn inside, so its keys of that group are not folded again. */
  group?: PresentationGroup;
  /** The whole draft, for controls that read across keys (role overrides, #1365). The root sets it. */
  document?: unknown;
  /** Open an agent's permissions on Agents, the one place they are edited (#1365). */
  onOpenPermissions?: (agentId: string) => void;
}

function Action({
  edits,
  children,
  form,
  ...rest
}: { edits: readonly EditIntent[]; children: string; form: StructuredFormProps } & Pick<
  React.ComponentProps<typeof Button>,
  "aria-label" | "tone"
>): JSX.Element {
  const access = form.access(edits);
  return (
    <Button
      {...rest}
      disabled={!access.allowed}
      {...(!access.allowed ? { disabledReason: access.reason } : {})}
      onClick={() => {
        if (form.access(edits).allowed) form.onEdit(edits);
      }}
    >
      {children}
    </Button>
  );
}

function creationOptions(shape: FieldShape): readonly { id: string; value: unknown }[] {
  if (shape.acceptsAbsent === "metadata-unavailable" || shape.acceptsNull === "metadata-unavailable") return [];
  const initial = initialValue(shape);
  if (initial.available) return [{ id: "entry", value: initial.value }];
  if (shape.kind === "scalar" && shape.visibility === "non-secret" && shape.field.type === "enum")
    return (shape.field.enum ?? []).map((id) => ({ id, value: id }));
  if (
    shape.kind === "union" &&
    shape.visibility === "non-secret" &&
    recordKeyError(shape.discriminator, {}) === undefined
  )
    return Object.entries(shape.branches)
      .filter(([, branch]) => branch.kind === "object" && initialValue(branch).available)
      .map(([id]) => ({ id, value: { [shape.discriminator]: id } }));
  return [];
}

function Create({
  shape,
  label,
  editsFor,
  form,
}: {
  shape: FieldShape;
  label: string;
  editsFor: (value: unknown) => readonly EditIntent[];
  form: StructuredFormProps;
}): JSX.Element {
  const options = creationOptions(shape);
  if (options.length === 0) return <Text style="caption">Creation requires supported metadata.</Text>;
  if (options.length === 1 && options[0]?.id === "entry")
    return (
      <Action edits={editsFor(options[0].value)} form={form}>
        {label}
      </Action>
    );
  return (
    <Menu
      label={label}
      items={options.map((option) => ({
        id: option.id,
        label: option.id,
        disabled: !form.access(editsFor(option.value)).allowed,
      }))}
      onChoose={(item) => {
        const selected = options.find((option) => option.id === item.id);
        if (selected) {
          const edits = editsFor(selected.value);
          if (form.access(edits).allowed) form.onEdit(edits);
        }
      }}
    >
      {label}
    </Menu>
  );
}

/**
 * What leaving an agent's policy field out means, for the fields whose default the metadata
 * cannot show: the native hook read as "Absent" and "Default withheld", and never said that
 * absence is off or how to opt in (#1109). Keyed on the field under `agents[n]`.
 */
const AGENT_FIELD_NOTES: Record<string, string> = {
  nativeToolHook:
    "Off when absent: no native pre-tool hook. experimental opts this agent in (docs/agent-hook-coverage.md).",
  codexExecGate: "Off when absent. experimental is refused for now.",
  "diagnostics.toolCalls": "off when absent: nothing is recorded. keep needs nativeToolHook: experimental.",
};

function fieldNote(path: DocumentPath): string | undefined {
  if (path[0] !== "agents" || typeof path[1] !== "number") return undefined;
  return AGENT_FIELD_NOTES[path.slice(2).join(".")];
}

/** Whether leaving the field out gives a default (#1358): its reset then reads "Reset to default", else "Clear". */
function hasDefault(shape: FieldShape): boolean {
  return shape.default.state === "available" || shape.default.state === "withheld";
}

function defaultHelp(shape: FieldShape): string {
  if (shape.default.state === "withheld") return "Default not shown.";
  if (shape.default.state === "metadata-unavailable") return "Default metadata unavailable.";
  if (shape.default.state === "available")
    return `Default when absent: ${JSON.stringify(shape.default.value)}. Explicit values are saved only when edited.`;
  return "No default.";
}

/** Ancestors and descendants obey the same gate; unavailable metadata cannot authorize a read. */
function unavailable(shape: FieldShape): boolean {
  return (
    shape.visibility !== "non-secret" ||
    shape.kind === "unsupported" ||
    typeof shape.acceptsAbsent !== "boolean" ||
    typeof shape.acceptsNull !== "boolean"
  );
}

function UnavailableField({ form }: { form: StructuredFormProps }): JSX.Element {
  const { shape, path, label } = form;
  // A section like every other field, so the name and the note sit on lines of their own:
  // two bare inline <Text>s in a plain <div> read "versionValue withheld" (#1560).
  if (shape.visibility !== "non-secret")
    return (
      <div className="orrery-config__section" role="group" aria-label={label}>
        <Text style="label-strong">{label}</Text>
        <Text style="caption">Value withheld. Authorized raw editing is separate.</Text>
      </div>
    );
  return (
    <div className="orrery-config__section" role="group" aria-label={label}>
      <Text style="label-strong">{label}</Text>
      <Text style="caption">Structured editing unavailable for this metadata.</Text>
      {form.onShowRaw && <Button onClick={() => form.onShowRaw?.(path)}>Open authorized raw view</Button>}
    </div>
  );
}

/** This node's presentation, when the form draws the short view (#1362). */
function presented(form: StructuredFormProps): FieldPresentation | undefined {
  if (form.presentation === undefined) return undefined;
  // What the daemon sent for this key wins over the shared table (#1367).
  const own = withWirePresentation(form.presentation[form.spelling ?? ""], form.shape);
  if (form.shape.presentation !== undefined) return own;
  return presentationFor(form.spelling ?? "", form.presentation);
}

/** The entry this exact key has, from the daemon or the table, without inheriting its container's. */
function ownPresentation(form: StructuredFormProps): FieldPresentation | undefined {
  if (form.presentation === undefined) return undefined;
  return withWirePresentation(form.presentation[form.spelling ?? ""], form.shape);
}

/** The short view draws a default key, and the root, without file captions or per-field raw buttons. */
function compactNode(form: StructuredFormProps): boolean {
  return form.presentation !== undefined && (form.spelling === "" || presented(form)?.tier === "default");
}

const startsWith = (path: DocumentPath, prefix: DocumentPath): boolean =>
  prefix.length <= path.length && prefix.every((part, index) => part === path[index]);

export function StructuredForm(props: StructuredFormProps): JSX.Element | null {
  if (presented(props)?.tier === "hidden") return null;
  // An array item or record value takes its container's tier, never its label or help.
  const presentation = ownPresentation(props);
  const rooted = props.spelling === "" && props.document === undefined ? { ...props, document: props.value } : props;
  const form = presentation === undefined ? rooted : { ...rooted, label: presentation.label };
  const { shape, path, label, value } = form;
  const compact = compactNode(form);
  const displayPath = pathLabel(path);
  if (presentation?.control === "capabilities" && !unavailable(shape)) return <CapabilityChecklist form={form} />;
  if (presentation?.control === "role-overrides" && !unavailable(shape))
    return <RoleOverrides form={form} document={form.document} />;
  if (presentation?.control === "permissions-link") return <PermissionsLink form={form} />;
  // A withheld key with its own write-only control (#1364): drawn by it, never by value.
  if (presentation?.control === "agent-arguments" && writeOnlyList(shape)) return <AgentArguments form={form} />;
  if (unavailable(shape)) {
    // A withheld default key is named with the file-only keys around it instead (#1362).
    if (compact && shape.visibility === "withheld") return null;
    return <UnavailableField form={form} />;
  }
  const error = form.errors.find((error) => samePath(error.path, path))?.message;
  const resetAndNull = (
    <>
      {/* The short view resets a single value, never a whole list or section at once (#1362). */}
      {value !== undefined && shape.acceptsAbsent === true && (!compact || shape.kind === "scalar") && (
        <Action
          edits={[{ kind: "remove", path }]}
          form={form}
          aria-label={
            hasDefault(shape)
              ? compact
                ? `Reset to default: ${label}`
                : `Reset to default: ${displayPath}`
              : `Clear: ${compact ? label : displayPath}`
          }
        >
          {hasDefault(shape) ? "Reset to default" : "Clear"}
        </Action>
      )}
      {value !== null && shape.acceptsNull === true && (
        <Action edits={[{ kind: "set", path, value: null }]} form={form} aria-label={`Set null: ${displayPath}`}>
          Set null
        </Action>
      )}
    </>
  );
  if (compact && shape.kind === "scalar")
    return (
      <div className="orrery-config__section">
        <Scalar form={form} shape={shape} />
        {resetAndNull}
      </div>
    );
  const objectEntries = (fields: Readonly<Record<string, FieldShape>>, skip?: string): ChildEntry[] =>
    Object.entries(fields)
      .filter(([key]) => key !== skip)
      .map(([key, field]) => ({
        key,
        shape: field,
        value: isObject(value) && Object.hasOwn(value, key) ? value[key] : undefined,
        path: [...path, key],
        spelling: childSpelling(form.spelling ?? "", "field", key),
      }));
  if (compact && shape.kind === "array" && stringItems(shape) && (value === undefined || listRoundTrips(value)))
    return (
      <div className="orrery-config__section">
        <StringList form={form} />
      </div>
    );
  return (
    <div className="orrery-config__section" role="group" aria-label={label}>
      {/* An entry's card already names it in its eyebrow. */}
      {!(compact && form.spelling?.endsWith("[]")) && <Text style="label-strong">{label}</Text>}
      {compact ? (
        presentation?.help !== undefined && <Text style="caption">{presentation.help}</Text>
      ) : (
        <>
          <Text style="mono-id">{displayPath}</Text>
          {presentation?.help !== undefined && <Text style="caption">{presentation.help}</Text>}
          <Text style="caption">
            {value === undefined ? "Absent. " : value === null ? "Explicit null. " : "Explicit value. "}
            {defaultHelp(shape)}
          </Text>
        </>
      )}
      {fieldNote(path) !== undefined && <Text style="caption">{fieldNote(path)}</Text>}
      {error !== undefined && shape.kind !== "scalar" && <Text style="caption">{error}</Text>}
      {resetAndNull}
      {form.presentation !== undefined && form.spelling === "" && <FileOnlyErrors form={form} />}
      {shape.kind === "scalar" ? (
        <Scalar form={form} shape={shape} />
      ) : shape.kind === "union" ? (
        <Union form={form} shape={shape} />
      ) : value === undefined || value === null ? (
        <Create
          shape={shape}
          form={form}
          label={presentation?.addLabel ?? `Create ${label}`}
          editsFor={(value) => [{ kind: "set", path, value }]}
        />
      ) : shape.kind === "object" && isObject(value) ? (
        <Children form={form} entries={objectEntries(shape.fields)} />
      ) : shape.kind === "array" && Array.isArray(value) ? (
        <ArrayEntries form={form} shape={shape} entries={value} />
      ) : shape.kind === "record" && shape.valueKind === "env" && isObject(value) ? (
        <EnvEntries form={form} shape={shape} />
      ) : shape.kind === "record" && isObject(value) ? (
        <RecordEntries form={form} shape={shape} />
      ) : (
        <Text style="caption">The value does not match supported metadata. Use authorized raw editing.</Text>
      )}
    </div>
  );
}

/** A withheld list of strings whose wrappers are known, which the write-only control edits (#1364). */
function writeOnlyList(shape: FieldShape): boolean {
  return (
    shape.kind === "array" &&
    shape.item.kind === "scalar" &&
    shape.item.field.type === "string" &&
    typeof shape.acceptsAbsent === "boolean" &&
    typeof shape.acceptsNull === "boolean"
  );
}

/** A list of plain words, such as an agent's roles, which the short view edits in one field. */
function stringItems(shape: Extract<FieldShape, { kind: "array" }>): boolean {
  const item = shape.item;
  return item.kind === "scalar" && item.visibility === "non-secret" && item.field.type === "string";
}

/**
 * Whether a list survives the comma field unchanged: every item a non-empty string with no comma
 * and no surrounding space. Any other list keeps the item editor, so no accepted value is split,
 * trimmed or dropped by an unrelated edit.
 */
export function listRoundTrips(value: unknown): boolean {
  return (
    Array.isArray(value) &&
    value.every((item) => typeof item === "string" && item !== "" && item === item.trim() && !item.includes(","))
  );
}

const splitList = (text: string): string[] =>
  text
    .split(",")
    .map((part) => part.trim())
    .filter((part) => part !== "");

/**
 * The short view's list field (#1362): one comma-separated input that writes the whole list.
 * What is typed stays as typed until the list it means changes from elsewhere.
 */
function StringList({ form }: { form: StructuredFormProps }): JSX.Element {
  const { path, label, value } = form;
  const items = Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
  const joined = items.join(", ");
  const [text, setText] = useState(joined);
  const current = useRef(items);
  current.current = items;
  useEffect(() => {
    setText((typed) => (sameValue(splitList(typed), current.current) ? typed : joined));
  }, [joined]);
  const error = form.errors.find((error) => startsWith(error.path, path))?.message;
  const access = form.access([{ kind: "set", path, value: items }]);
  const help = [ownPresentation(form)?.help, "Separate with commas.", access.allowed ? undefined : access.reason]
    .filter((line): line is string => line !== undefined)
    .join(" ");
  return (
    <ConfigField label={label} path={pathLabel(path)} help={help} {...(error === undefined ? {} : { error })}>
      {(control) => (
        <input
          {...control}
          className={`orrery-input ${textClass("mono-body")}`}
          value={text}
          readOnly={!access.allowed}
          onChange={(event) => {
            setText(event.target.value);
            const next = splitList(event.target.value);
            const edits: EditIntent[] = [{ kind: "set", path, value: next }];
            if (!sameValue(next, items) && form.access(edits).allowed) form.onEdit(edits);
          }}
        />
      )}
    </ConfigField>
  );
}

interface ChildEntry {
  key: string;
  shape: FieldShape;
  value: unknown;
  path: DocumentPath;
  spelling: string;
}

/** The keys of an object or variant. The short view folds advanced keys into their groups (#1362). */
function Children({ form, entries }: { form: StructuredFormProps; entries: readonly ChildEntry[] }): JSX.Element {
  const draw = (entry: ChildEntry, group = form.group): JSX.Element => (
    <StructuredForm
      {...form}
      key={entry.key}
      shape={entry.shape}
      value={entry.value}
      path={entry.path}
      label={entry.key}
      spelling={entry.spelling}
      {...(group === undefined ? {} : { group })}
    />
  );
  if (form.presentation === undefined) return <>{entries.map((entry) => draw(entry))}</>;
  const table = form.presentation;
  const inline: ChildEntry[] = [];
  const groups = new Map<PresentationGroup, ChildEntry[]>();
  const fileOnly: { entry: ChildEntry; label: string; group: PresentationGroup | undefined }[] = [];
  const emptied: PresentationGroup[] = [];
  for (const entry of entries) {
    const presentation =
      withWirePresentation(table[entry.spelling], entry.shape) ?? presentationFor(entry.spelling, table);
    // Drawn with the rest of its group at another level (#1365).
    if (presentation?.drawnIn !== undefined && presentation.drawnIn !== form.group) continue;
    const withheldDefault =
      presentation?.tier === "default" &&
      compactNode(form) &&
      entry.shape.visibility === "withheld" &&
      presentation.control === undefined;
    if (presentation?.tier === "hidden" || withheldDefault) {
      if (entry.value !== undefined)
        fileOnly.push({ entry, label: presentation?.label ?? entry.key, group: presentation?.group });
      continue;
    }
    // An unclassified key is drawn where it is, under its own name; the classification test fails for it.
    if (presentation?.tier !== "advanced" || presentation.group === undefined || presentation.group === form.group) {
      inline.push(entry);
      continue;
    }
    if (emptyGroup(presentation.group, entry.value)) {
      if (!emptied.includes(presentation.group)) emptied.push(presentation.group);
      continue;
    }
    groups.set(presentation.group, [...(groups.get(presentation.group) ?? []), entry]);
  }
  const notesFor = (group: PresentationGroup | undefined): string[] =>
    fileOnly
      .filter((item) =>
        item.group !== undefined && groups.has(item.group) ? item.group === group : group === undefined,
      )
      .map((item) => item.label);
  const root = form.spelling === "";
  // Concurrency limits hold every cap in one place: the daemon's, then each agent's and host's (#1365).
  const caps = root && groups.has("concurrency") ? perEntryCaps(form) : [];
  if (caps.length > 0)
    groups.set("concurrency", [...(groups.get("concurrency") ?? []), ...caps.map((cap) => cap.entry)]);
  const capLabel = new Map(caps.map((cap) => [cap.entry.key, cap.label]));
  const disclosures = [...groups].map(([group, members]) => (
    <Disclosure key={group} form={form} group={group} members={members} fileOnly={notesFor(group)}>
      {members.map((entry) =>
        capLabel.has(entry.key) ? (
          <StructuredForm
            {...form}
            key={entry.key}
            shape={entry.shape}
            value={entry.value}
            path={entry.path}
            label={capLabel.get(entry.key)!}
            spelling={entry.spelling}
            group={group}
            presentation={{
              ...table,
              [entry.spelling]: { ...table[entry.spelling]!, label: capLabel.get(entry.key)! },
            }}
          />
        ) : (
          draw(entry, group)
        ),
      )}
    </Disclosure>
  ));
  return (
    <>
      {inline.map((entry) => draw(entry))}
      <FileOnlyNote form={form} labels={notesFor(undefined)} />
      {root ? (
        <section className="orrery-config__section" aria-label="Advanced">
          <Text style="label-strong">Advanced</Text>
          {disclosures}
          {emptied.length > 0 && (
            <Text style="caption">
              {emptied.map(groupLabel).join(" and ")} are added in Edit YAML until one is set.
            </Text>
          )}
          {form.onShowRaw && <Button onClick={() => form.onShowRaw?.(form.path)}>Edit YAML</Button>}
        </section>
      ) : (
        disclosures
      )}
    </>
  );
}

/** Each agent's and SSH host's own session cap, for the Concurrency limits group (#1365). */
function perEntryCaps(form: StructuredFormProps): { entry: ChildEntry; label: string }[] {
  const root = form.shape;
  const value = form.value;
  if (root.kind !== "object" || !isObject(value)) return [];
  const out: { entry: ChildEntry; label: string }[] = [];
  for (const [list, noun] of [
    ["agents", "Agent"],
    ["hosts", "Host"],
  ] as const) {
    const listShape = root.fields[list];
    const entries = value[list];
    if (listShape?.kind !== "array" || !Array.isArray(entries)) continue;
    entries.forEach((item, index) => {
      if (!isObject(item)) return;
      const itemShape =
        listShape.item.kind === "union"
          ? listShape.item.branches[String(item[listShape.item.discriminator])]
          : listShape.item;
      const cap = itemShape?.kind === "object" ? itemShape.fields.maxSessions : undefined;
      if (cap === undefined) return;
      const id = typeof item.id === "string" ? item.id : `${index + 1}`;
      const label = `${noun} ${id}: sessions at once`;
      out.push({
        label,
        entry: {
          key: `${list}.${index}.maxSessions`,
          // The daemon's label names the key; here it names the agent or host it caps.
          shape: cap.presentation === undefined ? cap : { ...cap, presentation: { ...cap.presentation, label } },
          value: item.maxSessions,
          path: [list, index, "maxSessions"],
          spelling: `${list}[].maxSessions`,
        },
      });
    });
  }
  return out;
}

/** Values the file sets under keys the form does not draw, named so nothing is lost silently (#1362). */
function FileOnlyNote({ form, labels }: { form: StructuredFormProps; labels: readonly string[] }): JSX.Element | null {
  if (labels.length === 0) return null;
  return (
    <div>
      <Text style="caption">Also set in the file: {labels.join(", ")}. These are kept when you save.</Text>
      {form.onShowRaw && <Button onClick={() => form.onShowRaw?.(form.path)}>Show in Edit YAML</Button>}
    </div>
  );
}

/**
 * A named group of advanced keys, collapsed until opened: a disclosure button that says in
 * `aria-expanded` whether its region is drawn (docs/design/50-accessibility-and-keyboard.md).
 * A validation error inside opens it, so the field with the error is on screen (#1362).
 */
function Disclosure({
  form,
  group,
  members,
  fileOnly,
  children,
}: {
  form: StructuredFormProps;
  group: PresentationGroup;
  members: readonly ChildEntry[];
  fileOnly: readonly string[];
  children: JSX.Element[];
}): JSX.Element {
  const region = useId();
  const failing = members.some((entry) => form.errors.some((error) => startsWith(error.path, entry.path)));
  const [open, setOpen] = useState(failing);
  useEffect(() => {
    if (failing) setOpen(true);
  }, [failing]);
  const label = groupLabel(group);
  return (
    <div className="orrery-config__group" data-group={group}>
      <Button
        className="orrery-config__disclosure"
        aria-expanded={open}
        aria-controls={region}
        onClick={() => setOpen(!open)}
      >
        {label}
      </Button>
      {failing && !open && <Text style="caption">A setting in {label} needs attention.</Text>}
      {fileOnly.length > 0 && !open && <Text style="caption">Includes settings set in the file only.</Text>}
      {open && (
        <div id={region} className="orrery-config__group-body">
          {children}
          <FileOnlyNote form={form} labels={fileOnly} />
        </div>
      )}
    </div>
  );
}

/** The shape node a document path names, or `undefined` once the path leaves the shape. */
function shapeAt(shape: FieldShape, path: DocumentPath): FieldShape | undefined {
  if (path.length === 0) return shape;
  const [head, ...rest] = path;
  if (shape.kind === "object" && typeof head === "string" && Object.hasOwn(shape.fields, head))
    return shapeAt(shape.fields[head]!, rest);
  if (shape.kind === "array" && typeof head === "number") return shapeAt(shape.item, rest);
  if (shape.kind === "record" && typeof head === "string") return shapeAt(shape.value, rest);
  if (shape.kind === "union" && typeof head === "string")
    for (const branch of Object.values(shape.branches))
      if (branch.kind === "object" && Object.hasOwn(branch.fields, head)) return shapeAt(branch.fields[head]!, rest);
  return undefined;
}

/**
 * Errors on keys the short view does not draw: hidden keys, and withheld values such as an
 * agent's arguments. Each is named in words and points to Edit YAML (#1362).
 */
function FileOnlyErrors({ form }: { form: StructuredFormProps }): JSX.Element | null {
  const table = form.presentation;
  if (table === undefined) return null;
  const undrawn = form.errors.flatMap((error) => {
    const spelling = spellingOf(form.shape, error.path);
    if (spelling === undefined) return [];
    const node = shapeAt(form.shape, error.path);
    const presentation = (node && withWirePresentation(table[spelling], node)) ?? presentationFor(spelling, table);
    const hidden = presentation?.tier === "hidden";
    // A withheld key with its own control says its errors there (#1364).
    const withheld =
      presentation?.tier === "default" &&
      node !== undefined &&
      node.visibility === "withheld" &&
      presentation.control === undefined;
    return hidden || withheld
      ? [{ label: presentation.label, path: pathLabel(error.path), message: error.message }]
      : [];
  });
  if (undrawn.length === 0) return null;
  return (
    <section className="orrery-config__section" aria-label="Errors in settings set in the file">
      <Text style="label-strong">Settings set in the file need attention</Text>
      {undrawn.map((item) => (
        <Text key={`${item.path}:${item.message}`} style="caption">
          {item.label} ({item.path}): {item.message}
        </Text>
      ))}
      {form.onShowRaw && <Button onClick={() => form.onShowRaw?.(form.path)}>Show in Edit YAML</Button>}
    </section>
  );
}

/** Whether entries of this item shape carry an `id` or `name` that can title them (#1357). */
function namesEntries(item: FieldShape): boolean {
  if (item.kind === "object") return Object.hasOwn(item.fields, "id") || Object.hasOwn(item.fields, "name");
  if (item.kind === "union") return Object.values(item.branches).some(namesEntries);
  return false;
}

/**
 * The title of each array entry card (#1357): its `id`, then its `name`, or "New entry" while it
 * has neither, when the item shape declares one of those fields. Other lists keep a positional
 * title. A title shared by two entries gains its position so every Delete and Move stays distinct.
 */
export function entryTitles(item: FieldShape, entries: readonly unknown[]): readonly (string | undefined)[] {
  if (!namesEntries(item)) return entries.map(() => undefined);
  const titles = entries.map((entry) => {
    if (isObject(entry))
      for (const key of ["id", "name"]) {
        const candidate = entry[key];
        if (typeof candidate === "string" && candidate.trim() !== "") return candidate;
      }
    return "New entry";
  });
  return titles.map((title, index) =>
    titles.indexOf(title) === titles.lastIndexOf(title) ? title : `${title} (${index + 1})`,
  );
}

/** After structural edits focus follows the destination row, or the add action when emptied. */
function ArrayEntries({
  form,
  shape,
  entries,
}: {
  form: StructuredFormProps;
  shape: Extract<FieldShape, { kind: "array" }>;
  entries: readonly unknown[];
}): JSX.Element {
  const root = useRef<HTMLDivElement>(null);
  const pendingFocus = useRef<number | undefined>(undefined);
  const actionForm: StructuredFormProps = {
    ...form,
    onEdit: (edits) => {
      const edit = edits[0];
      if (edit?.kind === "insert") pendingFocus.current = edit.index;
      if (edit?.kind === "move") pendingFocus.current = edit.to;
      if (edit?.kind === "remove" && typeof edit.path.at(-1) === "number")
        pendingFocus.current = Math.min(edit.path.at(-1) as number, entries.length - 2);
      form.onEdit(edits);
    },
  };
  useLayoutEffect(() => {
    const index = pendingFocus.current;
    if (index === undefined) return;
    pendingFocus.current = undefined;
    const row =
      index < 0
        ? root.current?.querySelector(":scope > [data-add-entry]")
        : root.current?.querySelectorAll(":scope > [data-entry-row]")[index];
    ((row?.querySelector("input, select") ?? row?.querySelector("button")) as HTMLElement | null)?.focus();
  }, [entries]);
  const displayPath = pathLabel(form.path);
  const titles = entryTitles(shape.item, entries);
  return (
    <div ref={root}>
      {entries.length === 0 && <Text style="caption">No entries.</Text>}
      {entries.map((entry, index) => {
        const title = titles[index];
        const named = title ?? `${displayPath}[${index}]`;
        return (
          <div key={form.rowKey(form.path, index)} data-entry-row>
            <Card eyebrow={title ?? `Entry ${index + 1}`}>
              <StructuredForm
                {...form}
                shape={shape.item}
                value={entry}
                path={[...form.path, index]}
                label={title ?? `${form.label} entry`}
                spelling={childSpelling(form.spelling ?? "", "item")}
              />
              <Action
                edits={[{ kind: "remove", path: [...form.path, index] }]}
                form={actionForm}
                aria-label={`Delete entry: ${named}`}
              >
                Delete entry
              </Action>
              {index > 0 && (
                <Action
                  edits={[{ kind: "move", path: form.path, from: index, to: index - 1 }]}
                  form={actionForm}
                  aria-label={`Move up: ${named}`}
                >
                  Move up
                </Action>
              )}
              {index < entries.length - 1 && (
                <Action
                  edits={[{ kind: "move", path: form.path, from: index, to: index + 1 }]}
                  form={actionForm}
                  aria-label={`Move down: ${named}`}
                >
                  Move down
                </Action>
              )}
            </Card>
          </div>
        );
      })}
      <div data-add-entry>
        <Create
          shape={shape.item}
          form={actionForm}
          label={ownPresentation(form)?.addLabel ?? `Add ${form.label} entry`}
          editsFor={(value) => [{ kind: "insert", path: form.path, index: entries.length, value }]}
        />
        {form.addAction?.(form.path)}
      </div>
    </div>
  );
}

function Scalar({
  form,
  shape,
}: {
  form: StructuredFormProps;
  shape: Extract<FieldShape, { kind: "scalar" }>;
}): JSX.Element {
  const { value, path, label } = form;
  const error = form.errors.find((error) => samePath(error.path, path))?.message;
  const allowed = (value: unknown): boolean => form.access([{ kind: "set", path, value }]).allowed;
  const change = (value: unknown): void => {
    const edits: EditIntent[] = [{ kind: "set", path, value }];
    if (form.access(edits).allowed) form.onEdit(edits);
  };
  const readable =
    typeof value === "string" || typeof value === "number" || typeof value === "boolean" ? String(value) : "";
  const editAccess = form.access([
    {
      kind: "set",
      path,
      value: shape.field.type === "boolean" ? value !== true : shape.field.type === "number" ? 0 : readable,
    },
  ]);
  const references = form.referenceChoices?.(path);
  const presentation = ownPresentation(form);
  // Milliseconds in the file are seconds in the form (#1362).
  const seconds = presentation?.unit === "ms" && shape.field.type === "number";
  const shown = seconds && typeof value === "number" ? String(msToSeconds(value)) : readable;
  const help = [presentation?.help, editAccess.allowed ? undefined : editAccess.reason].filter(
    (line): line is string => line !== undefined,
  );
  return (
    <ConfigField
      label={seconds ? `${label} (seconds)` : label}
      path={pathLabel(path)}
      {...(error === undefined ? {} : { error })}
      {...(help.length === 0 ? {} : { help: help.join(" ") })}
      {...(form.onShowRaw === undefined || compactNode(form) ? {} : { onShowRaw: () => form.onShowRaw?.(path) })}
    >
      {(control) =>
        references !== undefined ? (
          <select
            {...control}
            className={`orrery-input ${textClass("mono-body")}`}
            value={readable}
            disabled={!editAccess.allowed}
            onChange={(event) => change(event.target.value)}
          >
            <option value="">Choose reference</option>
            {readable && !references.includes(readable) && (
              <option value={readable}>{readable} (unavailable reference)</option>
            )}
            {references.map((choice) => (
              <option key={choice} value={choice}>
                {choice}
              </option>
            ))}
          </select>
        ) : shape.field.type === "enum" ? (
          <Menu
            label={label}
            triggerProps={control}
            items={(shape.field.enum ?? []).map((choice) => ({
              id: choice,
              label: presentation?.choices?.[choice] ?? choice,
              disabled: !allowed(choice),
            }))}
            onChoose={(item) => change(item.id)}
          >
            {readable === "" ? "Choose" : (presentation?.choices?.[readable] ?? readable)}
          </Menu>
        ) : shape.field.type === "boolean" ? (
          // A real switch (#1363): its state is the control's own, not a pressed button's label.
          <span className={`orrery-field__switch ${textClass("body")}`}>
            <input
              {...control}
              type="checkbox"
              role="switch"
              checked={value === true}
              disabled={!allowed(value !== true)}
              title={editAccess.allowed ? undefined : editAccess.reason}
              onChange={(event) => change(event.target.checked)}
            />
            <span aria-hidden="true">{value === true ? "On" : "Off"}</span>
          </span>
        ) : shape.field.type === "string" || shape.field.type === "number" ? (
          <input
            {...control}
            className={`orrery-input ${textClass("mono-body")}`}
            type={shape.field.type === "number" ? "number" : "text"}
            value={shown}
            readOnly={!allowed(shape.field.type === "number" ? 0 : "")}
            onChange={(event) => {
              const text = event.target.value;
              if (shape.field.type === "string") change(text);
              else if (text === "") {
                // Deleting a number's text clears it, back to its default where it has one (#1363).
                const clear: EditIntent[] = [{ kind: "remove", path }];
                if (value !== undefined && shape.acceptsAbsent === true && form.access(clear).allowed)
                  form.onEdit(clear);
              } else if (Number.isFinite(Number(text))) change(seconds ? secondsToMs(Number(text)) : Number(text));
            }}
          />
        ) : (
          <Text style="caption">Unsupported scalar metadata.</Text>
        )
      }
    </ConfigField>
  );
}

function RecordEntries({
  form,
  shape,
}: {
  form: StructuredFormProps;
  shape: Extract<FieldShape, { kind: "record" }>;
}): JSX.Element {
  const [key, setKey] = useState("");
  const root = useRef<HTMLDivElement>(null);
  const keyInput = useRef<HTMLInputElement>(null);
  const pendingFocus = useRef<string | null | undefined>(undefined);
  const { value, path, label } = form;
  const issue = recordKeyError(key, value, shape.keyFormat);
  const editableKeys = Object.keys(isObject(value) ? value : {}).filter(
    (entryKey) => recordKeyError(entryKey, {}, shape.keyFormat) === undefined,
  );
  const deletionForm: StructuredFormProps = {
    ...form,
    onEdit: (edits) => {
      const deleted = edits[0]?.path.at(-1);
      const index = typeof deleted === "string" ? editableKeys.indexOf(deleted) : -1;
      pendingFocus.current = editableKeys[index + 1] ?? editableKeys[index - 1] ?? null;
      form.onEdit(edits);
    },
  };
  useLayoutEffect(() => {
    const destination = pendingFocus.current;
    if (destination === undefined) return;
    pendingFocus.current = undefined;
    const row = [...(root.current?.querySelectorAll<HTMLElement>(":scope > [data-record-entry]") ?? [])].find(
      (row) => row.dataset.recordEntry === destination,
    );
    const control =
      row?.querySelector<HTMLInputElement | HTMLSelectElement>("input, select") ??
      row?.querySelector<HTMLButtonElement>("button") ??
      keyInput.current;
    control?.focus();
  }, [value]);
  return (
    <div ref={root}>
      {Object.entries(isObject(value) ? value : {}).map(([entryKey, entry]) => (
        <div key={entryKey} data-record-entry={entryKey}>
          <Card eyebrow={entryKey}>
            {recordKeyError(entryKey, {}, shape.keyFormat) === undefined ? (
              <StructuredForm
                {...form}
                shape={shape.value}
                value={entry}
                path={[...path, entryKey]}
                label={entryKey}
                spelling={childSpelling(form.spelling ?? "", "value")}
              />
            ) : (
              <Text style="caption">This key requires authorized raw editing.</Text>
            )}
            {recordKeyError(entryKey, {}, shape.keyFormat) === undefined && (
              <Action
                edits={[{ kind: "remove", path: [...path, entryKey] }]}
                form={deletionForm}
                aria-label={`Delete entry: ${pathLabel([...path, entryKey])}`}
              >
                Delete entry
              </Action>
            )}
          </Card>
        </div>
      ))}
      <ConfigField
        label={`New ${label} key`}
        path={pathLabel(path)}
        {...(key === "" || issue === undefined ? {} : { error: issue })}
      >
        {(control) => (
          <input
            {...control}
            ref={keyInput}
            className={`orrery-input ${textClass("mono-body")}`}
            value={key}
            onChange={(event) => setKey(event.target.value)}
          />
        )}
      </ConfigField>
      {issue === undefined ? (
        <Create
          shape={shape.value}
          form={form}
          label={`Add ${label} key`}
          editsFor={(value) => [{ kind: "set", path: [...path, key], value }]}
        />
      ) : (
        <Button disabled disabledReason={issue}>
          Add key
        </Button>
      )}
    </div>
  );
}

/** Typed `NAME=value` is a literal, which the form never takes (#1364). */
export const LITERAL_REFUSED =
  "Values here are secret references only. Write a literal value in Edit YAML, under Advanced.";

const isSecretRef = (value: unknown): value is { secret: string } =>
  isObject(value) && Object.keys(value).length === 1 && typeof value.secret === "string";

/**
 * An environment map (#335/#336): each variable is a secret reference picked from the draft's
 * `secrets:` ids, or a literal whose text is never drawn. A literal can be replaced by a
 * reference or deleted; new variables are added as references only.
 */
function EnvEntries({
  form,
  shape,
}: {
  form: StructuredFormProps;
  shape: Extract<FieldShape, { kind: "record" }>;
}): JSX.Element {
  const [name, setName] = useState("");
  const [secret, setSecret] = useState("");
  const { value, path, label } = form;
  const entries = Object.entries(isObject(value) ? value : {});
  const choicesFor = (variable: string): readonly string[] =>
    form.referenceChoices?.([...path, variable, "secret"]) ?? [];
  const issue = name.includes("=") ? LITERAL_REFUSED : recordKeyError(name, value, shape.keyFormat);
  const newChoices = choicesFor(name === "" ? "variable" : name);
  const addEdits: readonly EditIntent[] = [{ kind: "set", path: [...path, name], value: { secret } }];
  const pick = (variable: string, id: string): void => {
    const edits: EditIntent[] = [{ kind: "set", path: [...path, variable], value: { secret: id } }];
    if (id !== "" && form.access(edits).allowed) form.onEdit(edits);
  };
  return (
    <div>
      {entries.length === 0 && <Text style="caption">No variables.</Text>}
      {entries.map(([variable, entry], index) => {
        // A name the form refuses may itself hold sensitive text (raw files accept any key), so
        // it is never put in the page: not as a title, an attribute, a label or a message (#1364).
        if (recordKeyError(variable, {}, shape.keyFormat) !== undefined)
          return (
            <div key={`unshown-${index}`} data-record-entry-unshown="">
              <Card eyebrow="Variable not shown">
                <Text style="caption">
                  This variable's name cannot be shown or edited here. Change it in Edit YAML.
                </Text>
                {form.onShowRaw && <Button onClick={() => form.onShowRaw?.(path)}>Edit YAML</Button>}
              </Card>
            </div>
          );
        const choices = choicesFor(variable);
        const current = isSecretRef(entry) ? entry.secret : "";
        const access = form.access([{ kind: "set", path: [...path, variable], value: { secret: current } }]);
        return (
          <div key={variable} data-record-entry={variable}>
            <Card eyebrow={variable}>
              <>
                <Text style="caption">
                  {isSecretRef(entry)
                    ? "Secret reference: the value is read on the secret's host when the server starts."
                    : typeof entry === "string"
                      ? "Literal value withheld. Replace it with a secret reference to keep it out of config, or change it in Edit YAML."
                      : "This value requires authorized raw editing."}
                </Text>
                {(isSecretRef(entry) || typeof entry === "string") && (
                  <ConfigField
                    label={`${variable} secret`}
                    path={pathLabel([...path, variable])}
                    {...(!access.allowed ? { help: access.reason } : {})}
                  >
                    {(control) => (
                      <select
                        {...control}
                        className={`orrery-input ${textClass("mono-body")}`}
                        value={current}
                        disabled={!access.allowed}
                        onChange={(event) => pick(variable, event.target.value)}
                      >
                        <option value="">Choose secret</option>
                        {current !== "" && !choices.includes(current) && (
                          <option value={current}>{current} (unavailable reference)</option>
                        )}
                        {choices.map((choice) => (
                          <option key={choice} value={choice}>
                            {choice}
                          </option>
                        ))}
                      </select>
                    )}
                  </ConfigField>
                )}
                <Action
                  edits={[{ kind: "remove", path: [...path, variable] }]}
                  form={form}
                  aria-label={`Delete variable: ${pathLabel([...path, variable])}`}
                >
                  Delete variable
                </Action>
              </>
            </Card>
          </div>
        );
      })}
      <ConfigField
        label={`New ${label} variable`}
        path={pathLabel(path)}
        {...(name === "" || issue === undefined ? {} : { error: issue })}
      >
        {(control) => (
          <input
            {...control}
            className={`orrery-input ${textClass("mono-body")}`}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
        )}
      </ConfigField>
      <Text style="caption">{LITERAL_REFUSED}</Text>
      {newChoices.length === 0 ? (
        <Text style="caption">Define a secret under secrets first, then reference it here.</Text>
      ) : (
        <ConfigField label={`New ${label} variable secret`} path={pathLabel(path)}>
          {(control) => (
            <select
              {...control}
              className={`orrery-input ${textClass("mono-body")}`}
              value={secret}
              onChange={(event) => setSecret(event.target.value)}
            >
              <option value="">Choose secret</option>
              {newChoices.map((choice) => (
                <option key={choice} value={choice}>
                  {choice}
                </option>
              ))}
            </select>
          )}
        </ConfigField>
      )}
      {issue === undefined && secret !== "" && newChoices.includes(secret) ? (
        <Action
          edits={addEdits}
          form={{
            ...form,
            onEdit: (edits) => {
              setName("");
              setSecret("");
              form.onEdit(edits);
            },
          }}
        >
          {`Add ${label} variable`}
        </Action>
      ) : (
        <Button disabled disabledReason={issue ?? "Choose a secret."}>
          {`Add ${label} variable`}
        </Button>
      )}
    </div>
  );
}

function Union({
  form,
  shape,
}: {
  form: StructuredFormProps;
  shape: Extract<FieldShape, { kind: "union" }>;
}): JSX.Element {
  const [pending, setPending] = useState<{
    value: unknown;
    shape: FieldShape;
    path: DocumentPath;
    edits: readonly EditIntent[];
  }>();
  const current = isObject(form.value) ? form.value[shape.discriminator] : undefined;
  const choices = presented(form);
  const branch =
    typeof current === "string" && Object.hasOwn(shape.branches, current) ? shape.branches[current] : undefined;
  const edits =
    pending !== undefined &&
    samePath(pending.path, form.path) &&
    sameValue(pending.value, form.value) &&
    sameValue(pending.shape, shape)
      ? pending.edits
      : undefined;
  useLayoutEffect(() => {
    // Once invalidated, a review must not reappear if the draft/path/schema later returns to its old value.
    if (pending && !edits) setPending(undefined);
  }, [pending, edits]);
  return (
    <>
      <Menu
        label={`${form.label} variant`}
        items={Object.keys(shape.branches)
          .filter((id) => id === current || !choices?.hiddenChoices?.includes(id))
          .map((id) => {
            const edits = switchVariant(shape, form.value, form.path, id);
            return {
              id,
              label: choices?.choices?.[id] ?? id,
              disabled: edits === undefined || !form.access(edits).allowed,
            };
          })}
        onChoose={(item) => {
          const edits = switchVariant(shape, form.value, form.path, item.id);
          if (item.id !== current && edits && form.access(edits).allowed)
            setPending({ value: form.value, shape, path: [...form.path], edits });
        }}
      >
        {typeof current === "string" ? (choices?.choices?.[current] ?? current) : "Choose variant"}
      </Menu>
      {edits && (
        <Card eyebrow="Review variant change">
          <Text style="caption">
            Known fields unique to the old variant will be removed. Common fields and extension fields remain.
          </Text>
          {edits
            .filter((edit) => edit.kind === "remove")
            .map((edit) => (
              <Text key={pathLabel(edit.path)} style="mono-id">
                {pathLabel(edit.path)}
              </Text>
            ))}
          <Action
            form={{
              ...form,
              onEdit: (edits) => {
                setPending(undefined);
                form.onEdit(edits);
              },
            }}
            edits={edits}
          >
            Confirm variant change
          </Action>
          <Button onClick={() => setPending(undefined)}>Cancel variant change</Button>
        </Card>
      )}
      {branch?.kind === "object" && isObject(form.value) ? (
        unavailable(branch) ? (
          <UnavailableField form={{ ...form, shape: branch }} />
        ) : (
          <Children
            form={form}
            entries={Object.entries(branch.fields)
              .filter(([key]) => key !== shape.discriminator)
              .map(([key, field]) => ({
                key,
                shape: field,
                value: Object.hasOwn(form.value as Record<string, unknown>, key)
                  ? (form.value as Record<string, unknown>)[key]
                  : undefined,
                path: [...form.path, key],
                spelling: childSpelling(form.spelling ?? "", "field", key),
              }))}
          />
        )
      ) : (
        <Text style="caption">Select a supported variant before editing its fields.</Text>
      )}
    </>
  );
}
