/**
 * Agent-designed UI: view spec v1 and its validator (#1965, protocol 2.140; incubating flag
 * `agent-ui`, ADR 0016).
 *
 * A view spec is one JSON object: `spec` (its version), `title`, an optional `summary`, `data`
 * (binding id to `{ source, params?, limit? }`) and `root`, a tree of nodes. A node is
 * `{ id, kind, ...props, children? }`: `kind` is an id from the component catalog and the other
 * keys are exactly that kind's props. Every schema is strict, so a key no schema names (`style`,
 * `class`, `html`, `href`, `src`, an `on*` handler, an expression) is an error, never passed
 * through. A node refers to data by binding id and to a value by field name; there is no way
 * to compute, format, concatenate or branch.
 *
 * `validateUiSpec` is the one validator: the daemon runs it before a spec is stored and again
 * when one is read, the app runs it before anything is drawn (it never trusts that a daemon
 * validated), and the CLI runs it for a person. It is pure, imports nothing from Node, and
 * never throws, whatever it is handed. It answers the parsed spec, or a bounded list of issues
 * `{ path, code, message }` that an agent can act on.
 *
 * Versions. `spec.major` must be this build's. A higher `spec.minor` may carry kinds and
 * sources this build does not know: a writer (the daemon) refuses such a spec, and a reader
 * that asks for `newerMinor: "placeholder"` (the app) keeps each unknown node as a
 * `$placeholder` node, which it draws as a placeholder, and each unknown source as an opaque
 * binding, which the daemon answers `unavailable`. Nothing is guessed.
 *
 * Spec 1.1 (#1976) added `timeline`, `workflow-graph` and `dependency-graph` and four sources.
 * A spec uses one only when its own `spec.minor` is at least the minor it arrived in
 * (`spec-version` otherwise): the minor a spec states is then true, which is what lets a reader
 * one minor behind draw placeholders for those nodes instead of refusing the whole spec.
 */
import { z } from "zod";
import {
  UI_COMPONENTS,
  UI_COMPONENT_KINDS,
  UI_GRAPH_SUBJECT,
  UI_KIND_PATTERN,
  UI_LIST_STATUS_TYPES,
  UI_NEEDED_FIELDS,
  UI_PRESENTATIONS_FOR,
  UI_SOURCE_PATTERN,
  uiComponent,
  uiDataSource,
  type UiDataShape,
  type UiDataSourceDefinition,
  type UiFieldDefinition,
  type UiFieldType,
  type UiNeededField,
  type UiPresentation,
  type UiShapeDefinition,
} from "./agent-ui-catalog.js";
import {
  UI_COUNT_FIELD,
  UI_LIMITS,
  UI_SPEC_VERSION,
  UiIdSchema,
  canonicalJson,
  uiInertText,
  uiText,
  utf8Bytes,
} from "./agent-ui-limits.js";

// ---------------------------------------------------------------- the schemas

const base = { id: UiIdSchema };
const StackOwn = z.strictObject({ ...base, kind: z.literal("stack"), ...UI_COMPONENTS.stack.props.shape });
const GridOwn = z.strictObject({ ...base, kind: z.literal("grid"), ...UI_COMPONENTS.grid.props.shape });
const SectionOwn = z.strictObject({ ...base, kind: z.literal("section"), ...UI_COMPONENTS.section.props.shape });
const NoteNodeSchema = z.strictObject({ ...base, kind: z.literal("note"), ...UI_COMPONENTS.note.props.shape });
const StatNodeSchema = z.strictObject({ ...base, kind: z.literal("stat"), ...UI_COMPONENTS.stat.props.shape });
const StatusCountsNodeSchema = z.strictObject({
  ...base,
  kind: z.literal("status-counts"),
  ...UI_COMPONENTS["status-counts"].props.shape,
});
const BarListNodeSchema = z.strictObject({
  ...base,
  kind: z.literal("bar-list"),
  ...UI_COMPONENTS["bar-list"].props.shape,
});
const TableNodeSchema = z.strictObject({ ...base, kind: z.literal("table"), ...UI_COMPONENTS.table.props.shape });
const ListNodeSchema = z.strictObject({ ...base, kind: z.literal("list"), ...UI_COMPONENTS.list.props.shape });
const KeyValueNodeSchema = z.strictObject({
  ...base,
  kind: z.literal("key-value"),
  ...UI_COMPONENTS["key-value"].props.shape,
});
const TimelineNodeSchema = z.strictObject({
  ...base,
  kind: z.literal("timeline"),
  ...UI_COMPONENTS.timeline.props.shape,
});
const WorkflowGraphNodeSchema = z.strictObject({
  ...base,
  kind: z.literal("workflow-graph"),
  ...UI_COMPONENTS["workflow-graph"].props.shape,
});
const DependencyGraphNodeSchema = z.strictObject({
  ...base,
  kind: z.literal("dependency-graph"),
  ...UI_COMPONENTS["dependency-graph"].props.shape,
});

/** The kind a reader gives a node whose own kind it does not know. Never written in a spec. */
export const UI_PLACEHOLDER_KIND = "$placeholder";
const PlaceholderNodeSchema = z.strictObject({
  ...base,
  kind: z.literal(UI_PLACEHOLDER_KIND),
  /** The kind the spec named. */
  of: z.string().regex(UI_KIND_PATTERN),
});

export type UiStackNode = z.infer<typeof StackOwn> & { children: UiNode[] };
export type UiGridNode = z.infer<typeof GridOwn> & { children: UiNode[] };
export type UiSectionNode = z.infer<typeof SectionOwn> & { children: UiNode[] };
export type UiNoteNode = z.infer<typeof NoteNodeSchema>;
export type UiStatNode = z.infer<typeof StatNodeSchema>;
export type UiStatusCountsNode = z.infer<typeof StatusCountsNodeSchema>;
export type UiBarListNode = z.infer<typeof BarListNodeSchema>;
export type UiTableNode = z.infer<typeof TableNodeSchema>;
export type UiListNode = z.infer<typeof ListNodeSchema>;
export type UiKeyValueNode = z.infer<typeof KeyValueNodeSchema>;
export type UiTimelineNode = z.infer<typeof TimelineNodeSchema>;
export type UiWorkflowGraphNode = z.infer<typeof WorkflowGraphNodeSchema>;
export type UiDependencyGraphNode = z.infer<typeof DependencyGraphNodeSchema>;
/**
 * A node of a kind from a newer spec minor, as a reader keeps it: its id and the kind it named,
 * none of its props or children. Only `validateUiSpec` makes one, and only when asked to.
 */
export type UiPlaceholderNode = z.infer<typeof PlaceholderNodeSchema>;
export type UiNode =
  | UiStackNode
  | UiGridNode
  | UiSectionNode
  | UiNoteNode
  | UiStatNode
  | UiStatusCountsNode
  | UiBarListNode
  | UiTableNode
  | UiListNode
  | UiKeyValueNode
  | UiTimelineNode
  | UiWorkflowGraphNode
  | UiDependencyGraphNode
  | UiPlaceholderNode;

/** The node union, recursive. `extra` is how the reader's union differs from the writer's. */
function nodeUnion(extra: readonly [] | readonly [typeof PlaceholderNodeSchema]): z.ZodType<UiNode> {
  const self: z.ZodType<UiNode> = z.lazy(() => {
    const children = z.array(self).min(1).max(UI_LIMITS.nodes);
    return z.discriminatedUnion("kind", [
      StackOwn.extend({ children }),
      GridOwn.extend({ children }),
      SectionOwn.extend({ children }),
      NoteNodeSchema,
      StatNodeSchema,
      StatusCountsNodeSchema,
      BarListNodeSchema,
      TableNodeSchema,
      ListNodeSchema,
      KeyValueNodeSchema,
      TimelineNodeSchema,
      WorkflowGraphNodeSchema,
      DependencyGraphNodeSchema,
      ...extra,
    ]);
  });
  return self;
}

/** A node as a spec may write it: one of the catalog's kinds, strict. */
export const UiNodeSchema: z.ZodType<UiNode> = nodeUnion([]);
/** A node as a reader holds it: the same, or a `$placeholder` the validator put there. */
const UiReadNodeSchema = nodeUnion([PlaceholderNodeSchema]);

/**
 * One binding. `params` is checked against the source's own strict schema by `validateUiSpec`;
 * here it is only an object. `limit` is how many rows to answer, where the source has rows.
 */
export const UiBindingSchema = z.strictObject({
  source: z.string().regex(UI_SOURCE_PATTERN, "a data source id from the catalog"),
  params: z.record(z.string(), z.unknown()).optional(),
  limit: z.number().int().min(1).max(UI_LIMITS.rows).optional(),
});
export type UiBinding = z.infer<typeof UiBindingSchema>;

const envelope = (root: z.ZodType<UiNode>) =>
  z.strictObject({
    spec: z.strictObject({ major: z.number().int().nonnegative(), minor: z.number().int().nonnegative() }),
    /** One line, shown in Orrery's frame around the view, in the list and in the palette. */
    title: uiText(UI_LIMITS.titleChars),
    summary: uiText(UI_LIMITS.summaryChars).optional(),
    /** Binding id to query. May be empty; at most `UI_LIMITS.bindings`. */
    data: z.record(UiIdSchema, UiBindingSchema),
    root,
  });

/**
 * A view spec's shape, strict. Shape only: the limits that span the whole spec, the catalog
 * checks on bindings and fields, and the version rules are `validateUiSpec`'s, which is what
 * every host calls.
 */
export const UiViewSpecSchema = envelope(UiNodeSchema);
const UiReadSpecSchema = envelope(UiReadNodeSchema);
export type UiViewSpec = z.infer<typeof UiViewSpecSchema>;

// ---------------------------------------------------------------- issues

export const UI_SPEC_ISSUE_CODES = [
  /** Not plain JSON: a function, a cycle, a non-finite number, an exotic object. */
  "not-json",
  /** Over `UI_LIMITS.specBytes` as canonical JSON. */
  "too-large",
  /** Nested past `UI_LIMITS.depth`. */
  "too-deep",
  "too-many-nodes",
  "too-many-bindings",
  "too-many-notes",
  /** More rows than `UI_LIMITS.drawnRows` over all the components that draw data. */
  "too-many-rows",
  /** A `spec.major` this build does not read, or a `spec.minor` newer than it writes. */
  "spec-version",
  /** A value of the wrong type, a missing key, a value outside its enumeration or range. */
  "invalid",
  /** A key no schema names. There is no pass-through. */
  "unknown-key",
  /** `__proto__`, `constructor` or `prototype` as a key, anywhere. */
  "forbidden-key",
  "forbidden-character",
  "not-nfc",
  "untrimmed",
  "too-many-lines",
  "too-long",
  "too-many-items",
  "unknown-kind",
  "unknown-source",
  /** A binding's params do not fit its source's schema. */
  "invalid-params",
  /** A `limit` on a source with no rows, or over the source's maximum. */
  "limit-not-allowed",
  "duplicate-id",
  /** A node names a binding `data` does not declare. */
  "unknown-binding",
  /** A binding no node uses. */
  "unused-binding",
  /** A component bound to a source that does not answer the shape it draws. */
  "wrong-data-shape",
  "unknown-field",
  /** A field whose type the slot cannot show (a stat's value must be a count). */
  "wrong-field-type",
  /** An `as` the field's type does not allow. */
  "presentation-not-allowed",
  "grid-nesting",
  /** More issues than `UI_LIMITS.issues`; the message says how many were left out. */
  "too-many-issues",
  // Warnings: reported beside a valid spec, never a refusal.
  "emoji",
  "sentence-case",
] as const;
/** The codes this build's validator writes: closed, so a switch over them is exhaustive. */
export const UiSpecIssueCodeSchema = z.enum(UI_SPEC_ISSUE_CODES);
export type UiSpecIssueCode = z.infer<typeof UiSpecIssueCodeSchema>;

/** What an issue code looks like, known or not: a lower-case word with hyphens. */
export const UI_SPEC_ISSUE_CODE_PATTERN = /^[a-z][a-z0-9-]{0,39}$/;

/**
 * An issue as a reader takes it from the wire. While the feature incubates `code` is open on
 * purpose (#1975): a later minor may add a code, and a reader that held the list closed would
 * refuse the whole answer for one word it does not know. A reader keeps such an issue, with
 * its path and message, as a generic one (`uiSpecIssueCode` answers `undefined` for it). The
 * validator itself only ever writes a code from `UI_SPEC_ISSUE_CODES` (`UiSpecIssue`).
 */
export const UiSpecIssueSchema = z.object({
  /** Where: `root.children[2].columns[0].as`, `data.active.params.status`, or empty for the whole spec. */
  path: z.string().max(400),
  code: z.string().regex(UI_SPEC_ISSUE_CODE_PATTERN, "an issue code: a lower-case word with hyphens"),
  /** One plain sentence. Anything echoed from the spec is cut and made inert first. */
  message: z.string().max(400),
});
/** An issue read from the wire: its code may be one this build does not know. */
export type UiSpecIssueRead = z.infer<typeof UiSpecIssueSchema>;
/** An issue as this build's validator writes it: its code is one of `UI_SPEC_ISSUE_CODES`. */
export interface UiSpecIssue extends UiSpecIssueRead {
  code: UiSpecIssueCode;
}

/** `code` as one of this build's codes, or `undefined` for a code a newer build wrote. */
export function uiSpecIssueCode(code: string): UiSpecIssueCode | undefined {
  return (UI_SPEC_ISSUE_CODES as readonly string[]).includes(code) ? (code as UiSpecIssueCode) : undefined;
}

export type UiSpecValidation =
  { ok: true; spec: UiViewSpec; warnings: UiSpecIssue[] } | { ok: false; issues: UiSpecIssue[] };

export interface UiValidateOptions {
  /**
   * What to do with a spec whose `minor` is newer than this build's. `refuse` (the default, a
   * writer's answer): a `spec-version` issue. `placeholder` (a reader's): unknown kinds become
   * `$placeholder` nodes and unknown sources stay opaque; everything this build does know is
   * still checked in full.
   */
  readonly newerMinor?: "refuse" | "placeholder";
}

class Issues {
  private readonly list: UiSpecIssue[] = [];
  private dropped = 0;
  add(path: string, code: UiSpecIssueCode, message: string): void {
    if (this.list.length >= UI_LIMITS.issues - 1) {
      this.dropped += 1;
      return;
    }
    this.list.push({ path: path.slice(0, 400), code, message: uiInertText(message, 400) });
  }
  get count(): number {
    return this.list.length + this.dropped;
  }
  done(): UiSpecIssue[] {
    if (this.dropped === 0) return this.list;
    return [
      ...this.list,
      {
        path: "",
        code: "too-many-issues",
        message: `${this.dropped} more ${this.dropped === 1 ? "issue was" : "issues were"} found; fix these first`,
      },
    ];
  }
}

/** A string from the spec, safe to put in a message: inert, cut, quoted. */
const show = (text: string): string => JSON.stringify(uiInertText(text, 40));
const list = (values: readonly string[]): string => values.join(", ");

// ---------------------------------------------------------------- reading untrusted JSON

const FORBIDDEN_KEYS = new Set(["__proto__", "constructor", "prototype"]);
/** No valid spec nests JSON this deep (8 node levels, each a few levels of JSON). */
const MAX_JSON_DEPTH = 48;
/** No spec under the byte limit holds more values than this. */
const MAX_JSON_VALUES = UI_LIMITS.specBytes;

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const proto: unknown = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

class Fatal extends Error {}

/**
 * Walk `input` as JSON before anything else reads it: only plain objects, arrays, strings,
 * finite numbers, booleans and null; no forbidden key; bounded in depth, in values and in
 * total string length, so nothing after this can be made to do unbounded work.
 */
function scanJson(input: unknown, issues: Issues): void {
  let values = 0;
  let chars = 0;
  const fail = (code: UiSpecIssueCode, message: string): never => {
    issues.add("", code, message);
    throw new Fatal();
  };
  const visit = (value: unknown, depth: number): void => {
    values += 1;
    if (values > MAX_JSON_VALUES) fail("too-large", `a spec is at most ${UI_LIMITS.specBytes} bytes of JSON`);
    if (depth > MAX_JSON_DEPTH) fail("too-deep", `a spec nests at most ${UI_LIMITS.depth} levels of components`);
    if (value === null || typeof value === "boolean") return;
    if (typeof value === "string") {
      chars += value.length;
      if (chars > UI_LIMITS.specBytes) fail("too-large", `a spec is at most ${UI_LIMITS.specBytes} bytes of JSON`);
      return;
    }
    if (typeof value === "number") {
      if (!Number.isFinite(value)) fail("not-json", "a spec holds only finite numbers");
      return;
    }
    if (Array.isArray(value)) {
      for (const item of value as unknown[]) visit(item, depth + 1);
      return;
    }
    if (!isPlainObject(value)) fail("not-json", "a spec is plain JSON: objects, arrays, strings, numbers, booleans");
    const record = value as Record<string, unknown>;
    for (const key of Reflect.ownKeys(record)) {
      if (typeof key !== "string") fail("not-json", "a spec is plain JSON: every key is a string");
      const name = key as string;
      if (FORBIDDEN_KEYS.has(name)) fail("forbidden-key", `${show(name)} is not allowed as a key anywhere in a spec`);
      chars += name.length;
      if (chars > UI_LIMITS.specBytes) fail("too-large", `a spec is at most ${UI_LIMITS.specBytes} bytes of JSON`);
      visit(record[name], depth + 1);
    }
  };
  visit(input, 0);
}

/**
 * Count the tree and bound its depth before any schema walks it, and replace each node of a
 * kind this build does not know with a `$placeholder` (reporting it unless a newer minor
 * explains it). Returns the tree to parse.
 */
function prepareTree(root: unknown, lenient: boolean, issues: Issues): unknown {
  let nodes = 0;
  const visit = (node: unknown, path: string, depth: number): unknown => {
    if (!isPlainObject(node)) return node;
    nodes += 1;
    if (nodes > UI_LIMITS.nodes) {
      issues.add("root", "too-many-nodes", `a view has at most ${UI_LIMITS.nodes} components`);
      throw new Fatal();
    }
    if (depth > UI_LIMITS.depth) {
      issues.add(path, "too-deep", `components nest at most ${UI_LIMITS.depth} levels, the root included`);
      throw new Fatal();
    }
    const kind = node.kind;
    if (typeof kind === "string" && !uiComponent(kind)) {
      const wellFormed = UI_KIND_PATTERN.test(kind);
      if (!(lenient && wellFormed))
        issues.add(
          `${path}.kind`,
          "unknown-kind",
          `${show(kind)} is not a component kind; the catalog has ${list(UI_COMPONENT_KINDS)}`,
        );
      return { id: node.id, kind: UI_PLACEHOLDER_KIND, of: wellFormed ? kind : "unknown" };
    }
    if (!Array.isArray(node.children)) return node;
    return {
      ...node,
      children: (node.children as unknown[]).map((child, index) =>
        visit(child, `${path}.children[${index}]`, depth + 1),
      ),
    };
  };
  return visit(root, "root", 1);
}

const SAFE_SEGMENT = /^[A-Za-z0-9_$-]{1,64}$/;
function pathOf(prefix: string, segments: readonly PropertyKey[]): string {
  let path = prefix;
  for (const segment of segments) {
    if (typeof segment === "number") path += `[${segment}]`;
    else {
      const key = typeof segment === "string" && SAFE_SEGMENT.test(segment) ? segment : "?";
      path += path ? `.${key}` : key;
    }
  }
  return path;
}

type ZodIssue = z.core.$ZodIssue;

/** Turn a schema's issues into ours. `asParams` marks a binding's params, which get their own code. */
function addZodIssues(found: readonly ZodIssue[], prefix: string, issues: Issues, asParams = false): void {
  for (const issue of found) {
    const path = pathOf(prefix, issue.path);
    const fallback: UiSpecIssueCode = asParams ? "invalid-params" : "invalid";
    switch (issue.code) {
      case "unrecognized_keys":
        for (const key of issue.keys)
          issues.add(
            pathOf(path, [key]),
            "unknown-key",
            `${show(key)} is not a key here; a spec has no pass-through keys`,
          );
        break;
      case "too_big":
        if (issue.origin === "string") issues.add(path, "too-long", `at most ${String(issue.maximum)} characters`);
        else if (issue.origin === "array") issues.add(path, "too-many-items", `at most ${String(issue.maximum)} items`);
        else issues.add(path, fallback, `at most ${String(issue.maximum)}`);
        break;
      case "too_small":
        if (issue.origin === "string") issues.add(path, fallback, "must not be empty");
        else if (issue.origin === "array") issues.add(path, fallback, `needs at least ${String(issue.minimum)}`);
        else issues.add(path, fallback, `at least ${String(issue.minimum)}`);
        break;
      case "custom": {
        const code = (issue.params as { uiCode?: unknown } | undefined)?.uiCode;
        const known = typeof code === "string" && (UI_SPEC_ISSUE_CODES as readonly string[]).includes(code);
        issues.add(path, known ? (code as UiSpecIssueCode) : fallback, issue.message);
        break;
      }
      case "invalid_union":
        issues.add(path, fallback, "does not fit any form this key takes");
        break;
      case "invalid_key":
        issues.add(path, fallback, "is not a valid id: a letter, then letters, digits, _ or -");
        break;
      default:
        // The schema's own sentence: it names expected types and options, never the value it was given.
        issues.add(path, fallback, issue.message);
    }
  }
}

// ---------------------------------------------------------------- catalog checks

type KnownNode = Exclude<UiNode, UiPlaceholderNode>;
interface Bound {
  /** `undefined`: the binding's source is from a newer minor, so nothing about it can be checked. */
  readonly source: UiDataSourceDefinition | undefined;
  readonly sourceId: string;
  /** The binding's params as the spec wrote them. */
  readonly params: Readonly<Record<string, unknown>>;
  used: boolean;
}

const versionOf = (minor: number): string => `${UI_SPEC_VERSION.major}.${minor}`;

function checkBindings(spec: UiViewSpec, lenient: boolean, issues: Issues): Map<string, Bound> {
  const bound = new Map<string, Bound>();
  for (const [id, binding] of Object.entries(spec.data)) {
    const path = `data.${id}`;
    const source = uiDataSource(binding.source);
    bound.set(id, { source, sourceId: binding.source, params: binding.params ?? {}, used: false });
    if (!source) {
      if (!lenient)
        issues.add(`${path}.source`, "unknown-source", `${show(binding.source)} is not a data source in the catalog`);
      continue;
    }
    if (source.since > spec.spec.minor)
      issues.add(
        `${path}.source`,
        "spec-version",
        `${binding.source} arrived in spec ${versionOf(source.since)}; a spec that uses it says spec.minor ${source.since}`,
      );
    const params = source.params.safeParse(binding.params ?? {});
    if (!params.success) addZodIssues(params.error.issues, `${path}.params`, issues, true);
    if (binding.limit !== undefined) {
      const max = source.shapes.rows?.max;
      if (max === undefined)
        issues.add(`${path}.limit`, "limit-not-allowed", `${binding.source} answers no rows, so it takes no limit`);
      else if (binding.limit > max)
        issues.add(`${path}.limit`, "limit-not-allowed", `${binding.source} answers at most ${max} rows`);
    }
  }
  return bound;
}

/** The checks a node's references to data go through. */
class DataChecks {
  constructor(
    private readonly bound: Map<string, Bound>,
    private readonly issues: Issues,
  ) {}

  /** The shape `shape` of binding `id`, used by the node at `path`; `undefined` when it cannot be checked. */
  shape(id: string, shape: UiDataShape, path: string, kind: string): UiShapeDefinition | undefined {
    const binding = this.bound.get(id);
    if (!binding) {
      this.issues.add(path, "unknown-binding", `${show(id)} is not a binding in data`);
      return undefined;
    }
    binding.used = true;
    if (!binding.source) return undefined;
    const definition = binding.source.shapes[shape];
    if (!definition)
      this.issues.add(
        path,
        "wrong-data-shape",
        `a ${kind} draws ${shape}, and ${binding.sourceId} answers ${list(Object.keys(binding.source.shapes))}`,
      );
    return definition;
  }

  /** The field `name` of `shape`, optionally of one of `types`, presented `as`. */
  field(
    shape: UiShapeDefinition | undefined,
    name: string,
    path: string,
    options: { types?: readonly UiFieldType[]; as?: UiPresentation | undefined; asPath?: string } = {},
  ): UiFieldDefinition | undefined {
    if (!shape) return undefined;
    const definition = Object.hasOwn(shape.fields, name) ? shape.fields[name] : undefined;
    if (!definition) {
      this.issues.add(
        path,
        "unknown-field",
        `${show(name)} is not a field here; it has ${list(Object.keys(shape.fields))}`,
      );
      return undefined;
    }
    if (options.types && !options.types.includes(definition.type))
      this.issues.add(
        path,
        "wrong-field-type",
        `${name} is a ${definition.type} field; this takes ${list(options.types)}`,
      );
    if (options.as !== undefined && !UI_PRESENTATIONS_FOR[definition.type].includes(options.as))
      this.issues.add(
        options.asPath ?? path,
        "presentation-not-allowed",
        `${name} is a ${definition.type} field, shown as ${list(UI_PRESENTATIONS_FOR[definition.type])}, not as ${options.as}`,
      );
    return definition;
  }

  /**
   * The rows of binding `id`, which the slot at `path` of a `kind` needs to hold `needed`: each
   * field present, of its type, and for an id naming that kind of object.
   */
  rowsWith(id: string, needed: Readonly<Record<string, UiNeededField>>, path: string, kind: string): void {
    const rows = this.shape(id, "rows", path, kind);
    if (!rows) return;
    const missing = Object.entries(needed).filter(([name, want]) => {
      const has = Object.hasOwn(rows.fields, name) ? rows.fields[name] : undefined;
      return !has || has.type !== want.type || (want.idKind !== undefined && has.idKind !== want.idKind);
    });
    if (missing.length === 0) return;
    const say = ([name, want]: [string, UiNeededField]) => `${name} (${want.idKind ?? want.type})`;
    this.issues.add(
      path,
      "wrong-data-shape",
      `this slot of a ${kind} needs rows with ${list(Object.entries(needed).map(say))}; ${this.bound.get(id)!.sourceId} has no ${list(missing.map(say))}`,
    );
  }

  /** Two bindings that draw one object name the same one: the `param` of both is equal. */
  sameSubject(a: string, b: string, param: string, path: string, kind: string): void {
    const [first, second] = [this.bound.get(a), this.bound.get(b)];
    if (!first?.source || !second?.source) return;
    const [one, other] = [first.params[param], second.params[param]];
    if (typeof one === "string" && typeof other === "string" && one !== other)
      this.issues.add(path, "invalid", `the two bindings of a ${kind} name the same ${param}; these name two`);
  }

  /** A stat's `value` or `of`: a count field of a record, or `$count` of rows. */
  count(ref: { data: string; field: string }, path: string): void {
    if (ref.field === UI_COUNT_FIELD) {
      this.shape(ref.data, "rows", `${path}.data`, "stat's $count");
      return;
    }
    this.field(this.shape(ref.data, "record", `${path}.data`, "stat"), ref.field, `${path}.field`, {
      types: ["count"],
    });
  }
}

function checkNode(node: KnownNode, path: string, checks: DataChecks): void {
  switch (node.kind) {
    case "stat":
      checks.count(node.value, `${path}.value`);
      if (node.of) checks.count(node.of, `${path}.of`);
      break;
    case "status-counts": {
      const groups = checks.shape(node.data, "groups", `${path}.data`, node.kind);
      if (groups?.key) checks.field(groups, groups.key, `${path}.data`, { types: ["status"] });
      break;
    }
    case "bar-list": {
      const groups = checks.shape(node.data, "groups", `${path}.data`, node.kind);
      checks.field(groups, node.label.field, `${path}.label.field`, { as: node.label.as, asPath: `${path}.label.as` });
      checks.field(groups, node.value.field, `${path}.value.field`, { types: ["count"] });
      break;
    }
    case "table": {
      const rows = checks.shape(node.data, "rows", `${path}.data`, node.kind);
      node.columns.forEach((column, index) =>
        checks.field(rows, column.field, `${path}.columns[${index}].field`, {
          as: column.as,
          asPath: `${path}.columns[${index}].as`,
        }),
      );
      break;
    }
    case "list": {
      const rows = checks.shape(node.data, "rows", `${path}.data`, node.kind);
      checks.field(rows, node.primary.field, `${path}.primary.field`, {
        as: node.primary.as,
        asPath: `${path}.primary.as`,
      });
      if (node.status)
        checks.field(rows, node.status.field, `${path}.status.field`, {
          types: UI_LIST_STATUS_TYPES,
          as: node.status.as,
          asPath: `${path}.status.as`,
        });
      if (node.meta)
        checks.field(rows, node.meta.field, `${path}.meta.field`, { as: node.meta.as, asPath: `${path}.meta.as` });
      break;
    }
    case "key-value": {
      const record = checks.shape(node.data, "record", `${path}.data`, node.kind);
      node.pairs.forEach((pair, index) =>
        checks.field(record, pair.field, `${path}.pairs[${index}].field`, {
          as: pair.as,
          asPath: `${path}.pairs[${index}].as`,
        }),
      );
      break;
    }
    case "timeline":
      checks.rowsWith(node.data, UI_NEEDED_FIELDS.timeline.data, `${path}.data`, node.kind);
      break;
    case "workflow-graph": {
      const needed = UI_NEEDED_FIELDS[node.kind];
      checks.rowsWith(node.nodes, needed.nodes, `${path}.nodes`, node.kind);
      checks.rowsWith(node.edges, needed.edges, `${path}.edges`, node.kind);
      if (node.steps !== undefined) checks.rowsWith(node.steps, needed.steps, `${path}.steps`, node.kind);
      checks.sameSubject(node.nodes, node.edges, UI_GRAPH_SUBJECT[node.kind].param, `${path}.edges`, node.kind);
      break;
    }
    case "dependency-graph": {
      const needed = UI_NEEDED_FIELDS[node.kind];
      checks.rowsWith(node.items, needed.items, `${path}.items`, node.kind);
      checks.rowsWith(node.edges, needed.edges, `${path}.edges`, node.kind);
      checks.sameSubject(node.items, node.edges, UI_GRAPH_SUBJECT[node.kind].param, `${path}.edges`, node.kind);
      break;
    }
    default:
      break;
  }
}

/**
 * The most rows `node` can draw from the bindings in `data`: what the render budget
 * (`UI_LIMITS.drawnRows`) sums. A `table` or `list` draws its binding's `limit`, or the
 * source's default when it names none; a `bar-list` or `status-counts` the most groups the
 * source answers; a `key-value` its pairs; a `stat` one. Of spec 1.1 (#1976), a `timeline`
 * draws a row a bucket, and a `workflow-graph` or `dependency-graph` draws its nodes and its
 * edges, counted like a table's rows; a step overlay marks nodes already counted. Layout, prose
 * and a `$placeholder` draw none. A binding whose source this build does not know (a newer minor) counts as the
 * most any source may answer. A renderer caps what it draws for a node at this number, so a
 * daemon that answers more rows than the spec asked for cannot spend more than the budget.
 */
export function uiNodeDrawnRows(node: UiNode, data: UiViewSpec["data"]): number {
  const binding = (id: string): UiBinding | undefined => (Object.hasOwn(data, id) ? data[id] : undefined);
  /** The rows one `rows` binding may answer: its `limit`, or the source's default, never past the source's most. */
  const rowsOf = (id: string): number => {
    const bound = binding(id);
    if (!bound) return 0;
    const rows = uiDataSource(bound.source)?.shapes.rows;
    const max = rows?.max ?? UI_LIMITS.rows;
    return Math.min(bound.limit ?? rows?.default ?? max, max);
  };
  switch (node.kind) {
    case "table":
    case "list":
    case "timeline":
      return rowsOf(node.data);
    case "workflow-graph":
      return rowsOf(node.nodes) + rowsOf(node.edges);
    case "dependency-graph":
      return rowsOf(node.items) + rowsOf(node.edges);
    case "bar-list":
    case "status-counts": {
      const bound = binding(node.data);
      if (!bound) return 0;
      return Math.min(uiDataSource(bound.source)?.shapes.groups?.max ?? UI_LIMITS.groups, UI_LIMITS.groups);
    }
    case "key-value":
      return node.pairs.length;
    case "stat":
      return 1;
    default:
      return 0;
  }
}

/** The rows a whole view can draw: `uiNodeDrawnRows` over every node. At most `UI_LIMITS.drawnRows` in a valid spec. */
export function uiDrawnRows(spec: Pick<UiViewSpec, "root" | "data">): number {
  let rows = 0;
  for (const { node } of uiNodes(spec)) rows += uiNodeDrawnRows(node, spec.data);
  return rows;
}

/** Every node of a spec with its path, parents first. */
export function* uiNodes(spec: Pick<UiViewSpec, "root">): Generator<{ node: UiNode; path: string; depth: number }> {
  const stack: { node: UiNode; path: string; depth: number }[] = [{ node: spec.root, path: "root", depth: 1 }];
  while (stack.length > 0) {
    const entry = stack.pop()!;
    yield entry;
    if ("children" in entry.node)
      for (let index = entry.node.children.length - 1; index >= 0; index--)
        stack.push({
          node: entry.node.children[index]!,
          path: `${entry.path}.children[${index}]`,
          depth: entry.depth + 1,
        });
  }
}

function checkTree(spec: UiViewSpec, bound: Map<string, Bound>, issues: Issues): void {
  const checks = new DataChecks(bound, issues);
  const seen = new Set<string>();
  let notes = 0;
  let graphs = 0;
  let placeholders = 0;
  let drawn = 0;
  const walk = (node: UiNode, path: string, grids: number): void => {
    if (seen.has(node.id))
      issues.add(`${path}.id`, "duplicate-id", `the id ${show(node.id)} is used by an earlier node`);
    seen.add(node.id);
    if (node.kind === UI_PLACEHOLDER_KIND) {
      placeholders += 1;
      return;
    }
    if (node.kind === "note") {
      notes += 1;
      if (notes === UI_LIMITS.notes + 1)
        issues.add(path, "too-many-notes", `a view has at most ${UI_LIMITS.notes} notes`);
    }
    if (node.kind === "workflow-graph" || node.kind === "dependency-graph") {
      graphs += 1;
      if (graphs === UI_LIMITS.graphs + 1)
        issues.add(path, "too-many-items", `a view has at most ${UI_LIMITS.graphs} graphs`);
    }
    const since = UI_COMPONENTS[node.kind].since;
    if (since > spec.spec.minor)
      issues.add(
        `${path}.kind`,
        "spec-version",
        `${node.kind} arrived in spec ${versionOf(since)}; a spec that uses it says spec.minor ${since}`,
      );
    const inGrids = node.kind === "grid" ? grids + 1 : grids;
    if (node.kind === "grid" && inGrids > UI_LIMITS.gridNesting)
      issues.add(path, "grid-nesting", `a grid may hold a grid, and no deeper than ${UI_LIMITS.gridNesting}`);
    checkNode(node, path, checks);
    drawn += uiNodeDrawnRows(node, spec.data);
    if ("children" in node) node.children.forEach((child, index) => walk(child, `${path}.children[${index}]`, inGrids));
  };
  walk(spec.root, "root", 0);
  if (drawn > UI_LIMITS.drawnRows)
    issues.add(
      "root",
      "too-many-rows",
      `a view draws at most ${UI_LIMITS.drawnRows} rows over all its components, and this one may draw ${drawn}; give its bindings a lower limit or use fewer tables and lists`,
    );
  // A node this build cannot read may be what uses a binding, so nothing can be called unused.
  if (placeholders > 0) return;
  for (const [id, binding] of bound)
    if (!binding.used) issues.add(`data.${id}`, "unused-binding", `no component uses the binding ${show(id)}`);
}

// ---------------------------------------------------------------- warnings

const EMOJI = /\p{Extended_Pictographic}/u;
/** Two or more words that each start with a capital, or a long word all in capitals. */
function notSentenceCase(text: string): boolean {
  const words = text.split(" ").filter((word) => /^\p{L}/u.test(word));
  if (words.some((word) => word.length >= 4 && word === word.toUpperCase() && word !== word.toLowerCase())) return true;
  return words.length >= 3 && words.every((word) => /^\p{Lu}/u.test(word));
}

function warningsOf(spec: UiViewSpec): UiSpecIssue[] {
  const warnings = new Issues();
  const text = (value: string | undefined, path: string, heading: boolean): void => {
    if (value === undefined) return;
    if (EMOJI.test(value)) warnings.add(path, "emoji", "Orrery's own text has no emoji; say it in words");
    if (heading && notSentenceCase(value))
      warnings.add(path, "sentence-case", "use sentence case: a capital for the first word and for names only");
  };
  text(spec.title, "title", true);
  text(spec.summary, "summary", false);
  for (const { node, path } of uiNodes(spec)) {
    switch (node.kind) {
      case "section":
        text(node.title, `${path}.title`, true);
        break;
      case "note":
        text(node.text, `${path}.text`, false);
        break;
      case "stat":
        text(node.label, `${path}.label`, true);
        text(node.noun, `${path}.noun`, false);
        break;
      case "status-counts":
        text(node.label, `${path}.label`, true);
        break;
      case "bar-list":
        text(node.noun, `${path}.noun`, false);
        text(node.empty, `${path}.empty`, false);
        break;
      case "table":
        node.columns.forEach((column, index) => text(column.label, `${path}.columns[${index}].label`, true));
        text(node.empty, `${path}.empty`, false);
        break;
      case "list":
        text(node.empty, `${path}.empty`, false);
        break;
      case "key-value":
        node.pairs.forEach((pair, index) => text(pair.label, `${path}.pairs[${index}].label`, true));
        break;
      case "timeline":
        text(node.label, `${path}.label`, true);
        text(node.noun, `${path}.noun`, false);
        text(node.empty, `${path}.empty`, false);
        break;
      case "workflow-graph":
      case "dependency-graph":
        text(node.label, `${path}.label`, true);
        text(node.empty, `${path}.empty`, false);
        break;
      default:
        break;
    }
  }
  return warnings.done();
}

// ---------------------------------------------------------------- the validator

function validate(input: unknown, options: UiValidateOptions, issues: Issues): UiSpecValidation {
  const refused = (): UiSpecValidation => ({ ok: false, issues: issues.done() });
  scanJson(input, issues);
  if (!isPlainObject(input)) {
    issues.add("", "invalid", "a view spec is a JSON object with spec, title, data and root");
    return refused();
  }
  if (utf8Bytes(canonicalJson(input)) > UI_LIMITS.specBytes) {
    issues.add("", "too-large", `a spec is at most ${UI_LIMITS.specBytes} bytes of JSON`);
    return refused();
  }

  // The version decides how everything after it is read, so it is settled first.
  let lenient = false;
  const version = input.spec;
  if (isPlainObject(version) && Number.isInteger(version.major) && Number.isInteger(version.minor)) {
    if (version.major !== UI_SPEC_VERSION.major) {
      issues.add("spec.major", "spec-version", `this build reads spec major ${UI_SPEC_VERSION.major} only`);
      return refused();
    }
    if ((version.minor as number) > UI_SPEC_VERSION.minor) {
      if (options.newerMinor !== "placeholder") {
        issues.add(
          "spec.minor",
          "spec-version",
          `this build writes spec ${UI_SPEC_VERSION.major}.${UI_SPEC_VERSION.minor}; a newer minor is not accepted`,
        );
        return refused();
      }
      lenient = true;
    }
  }

  if (isPlainObject(input.data) && Object.keys(input.data).length > UI_LIMITS.bindings) {
    issues.add("data", "too-many-bindings", `a view has at most ${UI_LIMITS.bindings} bindings`);
    return refused();
  }

  const parsed = UiReadSpecSchema.safeParse({ ...input, root: prepareTree(input.root, lenient, issues) });
  if (!parsed.success) addZodIssues(parsed.error.issues, "", issues);
  if (!parsed.success || issues.count > 0) return refused();

  const spec = parsed.data;
  checkTree(spec, checkBindings(spec, lenient, issues), issues);
  if (issues.count > 0) return refused();
  return { ok: true, spec, warnings: warningsOf(spec) };
}

/**
 * Validate a view spec. Pure; never throws, whatever `input` is. See the file comment for what
 * is checked and how versions are read.
 */
export function validateUiSpec(input: unknown, options: UiValidateOptions = {}): UiSpecValidation {
  const issues = new Issues();
  try {
    return validate(input, options, issues);
  } catch (error) {
    if (!(error instanceof Fatal) || issues.count === 0)
      issues.add("", "not-json", "the spec could not be read as plain JSON");
    return { ok: false, issues: issues.done() };
  }
}

/** The data sources a valid spec reads, with the permission each needs: what an approval card lists. */
export function uiSpecSources(
  spec: Pick<UiViewSpec, "data">,
): { binding: string; source: string; permission?: string }[] {
  return Object.entries(spec.data).map(([binding, { source }]) => {
    const permission = uiDataSource(source)?.permission;
    return { binding, source, ...(permission ? { permission } : {}) };
  });
}
