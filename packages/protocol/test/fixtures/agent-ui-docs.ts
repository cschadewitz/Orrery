/**
 * The tables of `docs/AGENT-UI.md`, made from the registries rather than written by hand (#1978).
 *
 * `uiDocBlocks()` answers each generated block of the page as Markdown: the spec version, the
 * component catalog, the data-source catalog with every field a source may answer, the field
 * types, the limits, the issue codes and the grants. Each is read from what the validator and
 * the daemon enforce (`UI_COMPONENTS`, `UI_DATA_SOURCES`, `UI_LIMITS`, `UI_SPEC_ISSUE_CODES`,
 * `UI_METHOD_GRANTS` and their neighbours), so a kind, a source, a field or a limit cannot change
 * without the page changing with it.
 *
 * A block sits in the page between two marker comments:
 *
 *   <!-- generated:agent-ui:components:start -->
 *   ...
 *   <!-- generated:agent-ui:components:end -->
 *
 * `applyUiDocBlocks(page)` replaces what is between each pair. The docs test
 * (`agent-ui-docs.test.ts`) fails when the page is not what that returns, and
 * `ORRERY_WRITE_FIXTURES=1` rewrites the page, as it rewrites the fixture files. Markdown is not
 * formatted by Prettier in this repository, so what this writes is the canonical text.
 *
 * The only prose here that no registry holds is one line a limit (`LIMIT_NOTES`): the registries
 * carry a limit's number and its doc comment, and a comment is not there at run time. The type
 * holds the notes to the limits, so a new limit does not compile until it has one.
 */
import { z } from "zod";
import {
  UI_COMPONENTS,
  UI_COUNT_FIELD,
  UI_DATA_LIMITS,
  UI_DATA_SHAPES,
  UI_DATA_SOURCES,
  UI_FIELD_TYPES,
  UI_ID_KINDS,
  UI_LIMITS,
  UI_METHOD_GRANTS,
  UI_PRESENTATIONS_FOR,
  UI_SPEC_ISSUE_CODES,
  UI_SPEC_MINORS,
  UI_SPEC_VERSION,
  UI_TIME_BUCKETS,
  UI_TIME_FIELDS,
  UI_VIEW_QUOTAS,
  UI_WINDOWS,
  type UiComponentDefinition,
  type UiDataSourceDefinition,
  type UiLimit,
} from "@orrery/protocol";

/** The names of the generated blocks, in the order the page holds them. */
export const UI_DOC_BLOCKS = [
  "spec",
  "components",
  "sources",
  "fields",
  "field-types",
  "limits",
  "issue-codes",
  "grants",
] as const;
export type UiDocBlock = (typeof UI_DOC_BLOCKS)[number];

export const uiDocMarker = (block: string, edge: "start" | "end"): string =>
  `<!-- generated:agent-ui:${block}:${edge} -->`;

/** One line a limit: what the number bounds. Held to `UI_LIMITS` by the type. */
const LIMIT_NOTES: Readonly<Record<UiLimit, string>> = {
  specBytes: "A spec as canonical JSON (sorted keys, no white space), in UTF-8 bytes.",
  nodes: "Components in a view, the root included.",
  depth: "Levels of nesting, the root being level 1.",
  bindings: "Data bindings a view may declare.",
  columns: "Columns of a `table`.",
  rows: "Rows one binding answers, and the most a `limit` may ask for.",
  rowsDefault: "Rows a binding answers when it names no `limit`.",
  drawnRows: "The render budget: rows a whole view may draw, summed over every component that draws data.",
  groups: "Groups a `groups` binding answers, and rows a `bar-list` draws.",
  pairs: "Pairs of a `key-value`.",
  gridColumns: "Columns of a `grid`.",
  gridNesting: "Grids on one path from the root: a grid may hold a grid, and no deeper.",
  notes: "`note` components in a view.",
  graphs: "`workflow-graph` and `dependency-graph` components in a view (spec 1.1).",
  timeBuckets: "Buckets a `runs.countByTime` binding answers, and bars a `timeline` draws (spec 1.1).",
  noteChars: "Characters of one `note`.",
  noteLines: "Lines of one `note`.",
  titleChars: "Characters of a view's `title`.",
  summaryChars: "Characters of a view's `summary`.",
  labelChars: "Characters of a label, a section title or a column heading.",
  emptyChars: "Characters of the line a data component shows when its binding answers nothing.",
  nounChars: "Characters of the noun a count agrees with.",
  idChars: "Characters of a node id or a binding id.",
  refChars: "Characters of an id a binding's params name (a run, a plan, a workflow).",
  filterValues: "Values of one enumerated filter.",
  issues: "Issues one validation answers; the rest are counted, not listed.",
};

const DATA_LIMIT_NOTES: Readonly<Record<keyof typeof UI_DATA_LIMITS, string>> = {
  bindingBytes: "One binding's answer as JSON, in bytes.",
  resultBytes: "A whole `ui.data.query` result, in bytes.",
  cellChars: "A text or machine cell, in UTF-16 units; the daemon cuts a longer value.",
  callsPerMinute: "`ui.data.query` calls a principal may make in a minute.",
};

const QUOTA_NOTES: Readonly<Record<keyof typeof UI_VIEW_QUOTAS, string>> = {
  views: "Views one owner holds, drafts and kept together.",
  drafts: "Drafts one owner holds.",
  revisions: "Revisions one view holds; past it the oldest that is neither current nor latest is dropped.",
  draftDays: "Days after its last change that a draft nobody kept is removed.",
  noteChars: "Characters of a revision's change note.",
  feedbackChars: "Characters of one comment.",
  feedback: "Comments one view holds, open and resolved together.",
  addresses: "Comments one revision may say it addresses.",
};

// ---------------------------------------------------------------- markdown

const code = (text: string): string => `\`${text}\``;
/** A table cell: one line, with the pipe a cell cannot hold escaped (and the backslash that escapes). */
const cell = (text: string): string => text.replace(/\s+/gu, " ").trim().replace(/[\\|]/gu, "\\$&");

function table(head: readonly string[], rows: readonly (readonly string[])[]): string {
  return [
    `| ${head.join(" | ")} |`,
    `| ${head.map(() => "---").join(" | ")} |`,
    ...rows.map((row) => `| ${row.map(cell).join(" | ")} |`),
  ].join("\n");
}

const amount = (value: number): string =>
  value >= 1024 && value % 1024 === 0 ? `${value} (${value / 1024} KiB)` : String(value);
const version = (minor: number): string => `${UI_SPEC_VERSION.major}.${minor}`;

// ---------------------------------------------------------------- props and params, in words

type JsonSchema = {
  type?: string;
  enum?: unknown[];
  const?: unknown;
  items?: JsonSchema;
  properties?: Record<string, JsonSchema>;
  required?: string[];
  minimum?: number;
  maximum?: number;
  minItems?: number;
  maxItems?: number;
  maxLength?: number;
};

const jsonSchema = (schema: z.ZodType): JsonSchema => z.toJSONSchema(schema, { unrepresentable: "any" }) as JsonSchema;

/** What a value of `schema` may be, as a few words: read from the schema the validator runs. */
function words(schema: JsonSchema): string {
  if (schema.enum) return schema.enum.map((value) => code(String(value))).join(", ");
  if (schema.const !== undefined) return code(JSON.stringify(schema.const));
  switch (schema.type) {
    case "boolean":
      return "true or false";
    case "integer":
    case "number":
      return schema.minimum !== undefined && schema.maximum !== undefined
        ? `a whole number, ${schema.minimum} to ${schema.maximum}`
        : "a number";
    case "string":
      return schema.maxLength === undefined ? "an id" : `text, at most ${schema.maxLength} characters`;
    case "array": {
      const of = schema.items ? words(schema.items) : "values";
      const many =
        schema.minItems !== undefined && schema.maxItems !== undefined
          ? `${schema.minItems} to ${schema.maxItems} of`
          : "a list of";
      return schema.items?.enum ? `${many}: ${of}` : `${many} ${of}`;
    }
    case "object":
      return `{ ${keys(schema)} }`;
    default:
      return "a value";
  }
}

/** An object's keys in the order its schema declares them; an optional one ends in `?`. */
function keys(schema: JsonSchema): string {
  const required = new Set(schema.required ?? []);
  return Object.keys(schema.properties ?? {})
    .map((key) => (required.has(key) ? key : `${key}?`))
    .join(", ");
}

/** One line a key: `status?`: what it may be. "None" for an object with no keys. */
function described(schema: z.ZodType): string {
  const json = jsonSchema(schema);
  const required = new Set(json.required ?? []);
  const lines = Object.entries(json.properties ?? {}).map(
    ([key, of]) => `${code(required.has(key) ? key : `${key}?`)}: ${words(of)}`,
  );
  return lines.length === 0 ? "None" : lines.join("; ");
}

// ---------------------------------------------------------------- the blocks

function specBlock(): string {
  return [
    `This build reads and writes spec ${code(`${UI_SPEC_VERSION.major}.${UI_SPEC_VERSION.minor}`)}.`,
    "",
    table(
      ["Spec", "Added"],
      UI_SPEC_MINORS.map((entry) => [code(version(entry.minor)), entry.added]),
    ),
  ].join("\n");
}

function componentsBlock(): string {
  const rows = Object.entries<UiComponentDefinition>(UI_COMPONENTS).map(([kind, definition]) => [
    code(kind),
    code(version(definition.since)),
    definition.children ? "yes" : "no",
    definition.data ? definition.data.map(code).join(", ") : "none",
    described(definition.props),
    definition.summary,
  ]);
  return table(["Kind", "Since", "Children", "Draws", "Props", "What it is"], rows);
}

const sources = (): [string, UiDataSourceDefinition][] => Object.entries(UI_DATA_SOURCES);

function sourcesBlock(): string {
  const rows = sources().map(([id, definition]) => [
    code(id),
    code(version(definition.since)),
    code(definition.method),
    code(definition.permission),
    Object.entries(definition.shapes)
      .map(([shape, of]) => {
        const bound =
          shape === "rows"
            ? `${of.default} by default, at most ${of.max}`
            : shape === "groups"
              ? `at most ${of.max}`
              : "";
        return bound ? `${code(shape)} (${bound})` : code(shape);
      })
      .join(", "),
    described(definition.params),
    definition.refreshOn.map(code).join(", "),
    definition.summary,
  ]);
  return table(
    ["Source", "Since", "Reads through", "Needs", "Answers", "Params", "Asked again after", "What it is"],
    rows,
  );
}

function fieldsBlock(): string {
  const rows = sources().flatMap(([id, definition]) =>
    Object.entries(definition.shapes).flatMap(([shape, of]) =>
      Object.entries(of.fields).map(([name, field]) => [
        code(id),
        code(shape),
        code(name),
        field.idKind ? `${code(field.type)} (${code(field.idKind)})` : code(field.type),
        field.description,
      ]),
    ),
  );
  return table(["Source", "Shape", "Field", "Type", "What it is"], rows);
}

function fieldTypesBlock(): string {
  return [
    table(
      ["Field type", "Presentations (`as`), the default first"],
      UI_FIELD_TYPES.map((type) => [code(type), UI_PRESENTATIONS_FOR[type].map(code).join(", ")]),
    ),
    "",
    `- Id kinds: ${UI_ID_KINDS.map(code).join(", ")}.`,
    `- Data shapes: ${UI_DATA_SHAPES.map(code).join(", ")}. Every ${code("rows")} binding also has ${code(UI_COUNT_FIELD)}: how many rows match.`,
    `- Windows a filter may name: ${UI_WINDOWS.map(code).join(", ")}.`,
    `- Windows a count over time may cover: ${Object.entries(UI_TIME_BUCKETS)
      .map(
        ([window, of]) =>
          `${code(window)} (${of.buckets} buckets of ${of.bucketMs === 3_600_000 ? "an hour" : "a day"})`,
      )
      .join(", ")}; by ${UI_TIME_FIELDS.map(code).join(" or ")}.`,
  ].join("\n");
}

function limitsBlock(): string {
  const rows = <T extends Record<string, number>>(limits: T, notes: Readonly<Record<keyof T, string>>): string[][] =>
    (Object.keys(limits) as (keyof T & string)[]).map((name) => {
      const note = notes[name];
      if (note === undefined) throw new Error(`the limit ${name} has no line in agent-ui-docs.ts`);
      return [code(name), amount(limits[name]!), note];
    });
  return [
    "A spec (`UI_LIMITS`), checked by the validator:",
    "",
    table(["Limit", "Value", "What it bounds"], rows(UI_LIMITS, LIMIT_NOTES)),
    "",
    "A view's data (`UI_DATA_LIMITS`), held by the daemon:",
    "",
    table(["Limit", "Value", "What it bounds"], rows(UI_DATA_LIMITS, DATA_LIMIT_NOTES)),
    "",
    "What the daemon keeps (`UI_VIEW_QUOTAS`):",
    "",
    table(["Quota", "Value", "What it bounds"], rows(UI_VIEW_QUOTAS, QUOTA_NOTES)),
  ].join("\n");
}

function issueCodesBlock(): string {
  return UI_SPEC_ISSUE_CODES.map(code).join(", ");
}

function grantsBlock(): string {
  return table(
    ["Grant", "Methods"],
    Object.entries(UI_METHOD_GRANTS).map(([grant, methods]) => [code(grant), methods.map(code).join(", ")]),
  );
}

/** Every generated block of `docs/AGENT-UI.md`, by name, as this build's registries make it. */
export function uiDocBlocks(): Record<UiDocBlock, string> {
  return {
    spec: specBlock(),
    components: componentsBlock(),
    sources: sourcesBlock(),
    fields: fieldsBlock(),
    "field-types": fieldTypesBlock(),
    limits: limitsBlock(),
    "issue-codes": issueCodesBlock(),
    grants: grantsBlock(),
  };
}

/** What `page` holds between the markers of `block`, or `undefined` when it has no such pair. */
export function uiDocBlockIn(page: string, block: string): string | undefined {
  const start = page.indexOf(uiDocMarker(block, "start"));
  const end = page.indexOf(uiDocMarker(block, "end"));
  if (start < 0 || end < start) return undefined;
  return page.slice(start + uiDocMarker(block, "start").length, end).replace(/^\n|\n$/gu, "");
}

/**
 * `page` with every generated block replaced by what the registries make now. Throws when a
 * block's markers are missing: a page that lost a table is not up to date.
 */
export function applyUiDocBlocks(page: string): string {
  let out = page;
  for (const [block, text] of Object.entries(uiDocBlocks())) {
    const from = uiDocMarker(block, "start");
    const to = uiDocMarker(block, "end");
    const start = out.indexOf(from);
    const end = out.indexOf(to);
    if (start < 0 || end < start) throw new Error(`docs/AGENT-UI.md has no generated block "${block}"`);
    out = `${out.slice(0, start + from.length)}\n${text}\n${out.slice(end)}`;
  }
  return out;
}
