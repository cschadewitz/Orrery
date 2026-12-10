/**
 * Agent-designed UI over the daemon (protocol 2.140, #1965; incubating flag `agent-ui`, ADR
 * 0014).
 *
 * - `ui.catalog` (`ui.read`): what a view may be made of on this daemon. Both catalogs as JSON
 *   Schema (the component kinds with their props, the data sources with their params and typed
 *   fields), the limits, the spec version the daemon accepts and one worked example. A designer,
 *   person or agent, designs against exactly what this daemon will accept.
 * - `ui.views.validate` (`ui.read`): `validateUiSpec` over the wire. It answers the parsed spec
 *   with any warnings, or the issues to fix. It stores nothing and reads no data.
 *
 * - `ui.data.query` (`ui.read`, 2.142, #1968): the data of one stored revision of the caller's
 *   own view, each binding read as the caller. See agent-ui-data.ts.
 *
 * The methods are in `hello.methods` only while the flag is on: with it off they answer as an
 * unknown method does, so an older client and a newer daemon with the flag off see nothing new.
 * Both are reads; a `--read-only` daemon lists them.
 *
 * A spec travels as plain JSON in both directions, never as a typed tree: the side that
 * receives one runs `validateUiSpec` itself before it uses it.
 */
import { z } from "zod";
import {
  UI_COMPONENTS,
  UI_DATA_SHAPES,
  UI_DATA_SOURCES,
  UI_ID_KINDS,
  UI_PRESENTATIONS_FOR,
  UI_SPEC_MINORS,
  type UiComponentDefinition,
  type UiDataSourceDefinition,
} from "./agent-ui-catalog.js";
import { UI_DATA_QUERY_METHOD } from "./agent-ui-data.js";
import { UI_EXAMPLE_SPEC } from "./agent-ui-example.js";
import { UI_COUNT_FIELD, UI_DATA_LIMITS, UI_LIMITS, UI_SPEC_VERSION, UI_WINDOWS } from "./agent-ui-limits.js";
import { UiSpecIssueSchema } from "./agent-ui-spec.js";
import { ProtocolVersionSchema } from "./version.js";

export const UI_CATALOG_METHOD = "ui.catalog";
export const UI_VIEWS_VALIDATE_METHOD = "ui.views.validate";

/** The methods that read nothing a person stored: listed whenever the flag is on. */
export const UI_CATALOG_METHODS = [UI_CATALOG_METHOD, UI_VIEWS_VALIDATE_METHOD] as const;
/**
 * A view's data (2.142, #1968): `ui.data.query`, declared in agent-ui-data.ts beside the shapes
 * it answers. Listed only while the flag is on and the daemon stores views.
 */
export const UI_DATA_METHODS = [UI_DATA_QUERY_METHOD] as const;
/** Every `ui.*` method that needs `ui.read`. */
export const UI_READ_METHODS = [...UI_CATALOG_METHODS, ...UI_DATA_METHODS] as const;
/** Every `ui.*` method this protocol version declares. */
export const UI_METHODS = [...UI_READ_METHODS] as const;

/** A view spec as it travels: a JSON object the receiver validates before use. */
export const UiSpecJsonSchema = z.record(z.string(), z.unknown());
export type UiSpecJson = z.infer<typeof UiSpecJsonSchema>;

const JsonSchemaSchema = z.record(z.string(), z.unknown());

export const UiCatalogParamsSchema = z.strictObject({});
export type UiCatalogParams = z.infer<typeof UiCatalogParamsSchema>;

export const UiCatalogFieldSchema = z.object({
  type: z.string(),
  idKind: z.string().optional(),
  description: z.string(),
});

export const UiCatalogShapeSchema = z.object({
  /** Field name to its type. A node may name only these, and `$count` on `rows`. */
  fields: z.record(z.string(), UiCatalogFieldSchema),
  /** `rows` and `groups`: the most items one binding answers. */
  max: z.number().int().positive().optional(),
  /** `rows`: what a binding with no `limit` answers. */
  default: z.number().int().positive().optional(),
  /** `groups`: the field a group is keyed by. */
  key: z.string().optional(),
});

export const UiCatalogComponentSchema = z.object({
  kind: z.string(),
  /** The spec minor the kind arrived in. */
  since: z.number().int().nonnegative(),
  summary: z.string(),
  children: z.boolean(),
  /** The data shapes the kind draws; absent for layout and prose. */
  data: z.array(z.string()).optional(),
  /** JSON Schema of the node's keys beside `id`, `kind` and `children`. */
  props: JsonSchemaSchema,
});
export type UiCatalogComponent = z.infer<typeof UiCatalogComponentSchema>;

export const UiCatalogSourceSchema = z.object({
  id: z.string(),
  since: z.number().int().nonnegative(),
  summary: z.string(),
  /** The daemon method the source reads, as the viewer. */
  method: z.string(),
  /** The permission that method needs; a viewer without it sees "no access" for the binding. */
  permission: z.string(),
  /** JSON Schema of the binding's `params`. */
  params: JsonSchemaSchema,
  shapes: z.record(z.string(), UiCatalogShapeSchema),
  /** Notifications that make an answer stale. */
  refreshOn: z.array(z.string()),
});
export type UiCatalogSource = z.infer<typeof UiCatalogSourceSchema>;

export const UiCatalogBodySchema = z.object({
  /** The spec version this daemon accepts: this `major`, and minors up to this one. */
  spec: ProtocolVersionSchema,
  /** What each spec minor added. */
  minors: z.array(z.object({ minor: z.number().int().nonnegative(), added: z.string() })),
  limits: z.record(z.string(), z.number()),
  dataLimits: z.record(z.string(), z.number()),
  /** Field type to the presentations (`as`) it allows; the first is the default. */
  presentations: z.record(z.string(), z.array(z.string())),
  idKinds: z.array(z.string()),
  shapes: z.array(z.string()),
  /** The relative windows a binding may filter by. */
  windows: z.array(z.string()),
  /** The field every `rows` binding has beside its source's own. */
  countField: z.string(),
  components: z.array(UiCatalogComponentSchema),
  sources: z.array(UiCatalogSourceSchema),
  /** One valid spec, as a worked example. */
  example: UiSpecJsonSchema,
});
export type UiCatalogBody = z.infer<typeof UiCatalogBodySchema>;

export const UiCatalogResultSchema = UiCatalogBodySchema.extend({ asOf: z.string() });
export type UiCatalogResult = z.infer<typeof UiCatalogResultSchema>;

const jsonSchema = (schema: z.ZodType): Record<string, unknown> => {
  // Refinements (the text rules) have no JSON Schema form; the validator enforces them.
  const { $schema: _dialect, ...rest } = z.toJSONSchema(schema, { unrepresentable: "any" }) as Record<string, unknown>;
  return rest;
};

function catalogComponent(kind: string, definition: UiComponentDefinition): UiCatalogComponent {
  return {
    kind,
    since: definition.since,
    summary: definition.summary,
    children: definition.children,
    ...(definition.data ? { data: [...definition.data] } : {}),
    props: jsonSchema(definition.props),
  };
}

function catalogSource(id: string, definition: UiDataSourceDefinition): UiCatalogSource {
  return {
    id,
    since: definition.since,
    summary: definition.summary,
    method: definition.method,
    permission: definition.permission,
    params: jsonSchema(definition.params),
    shapes: Object.fromEntries(
      Object.entries(definition.shapes).map(([shape, of]) => [
        shape,
        {
          fields: Object.fromEntries(
            Object.entries(of.fields).map(([name, field]) => [
              name,
              { type: field.type, ...(field.idKind ? { idKind: field.idKind } : {}), description: field.description },
            ]),
          ),
          ...(of.max === undefined ? {} : { max: of.max }),
          ...(of.default === undefined ? {} : { default: of.default }),
          ...(of.key === undefined ? {} : { key: of.key }),
        },
      ]),
    ),
    refreshOn: [...definition.refreshOn],
  };
}

let cached: UiCatalogBody | undefined;

/**
 * Both catalogs as data: what `ui.catalog` answers, without its `asOf`. Built once; the
 * registries do not change while a process runs. Pure and node-free, so a client can also read
 * its own build's catalog without a daemon.
 */
export function uiCatalog(): UiCatalogBody {
  cached ??= {
    spec: { ...UI_SPEC_VERSION },
    minors: UI_SPEC_MINORS.map((entry) => ({ ...entry })),
    limits: { ...UI_LIMITS },
    dataLimits: { ...UI_DATA_LIMITS },
    presentations: Object.fromEntries(Object.entries(UI_PRESENTATIONS_FOR).map(([type, as]) => [type, [...as]])),
    idKinds: [...UI_ID_KINDS],
    shapes: [...UI_DATA_SHAPES],
    windows: [...UI_WINDOWS],
    countField: UI_COUNT_FIELD,
    components: Object.entries(UI_COMPONENTS).map(([kind, definition]) => catalogComponent(kind, definition)),
    sources: Object.entries(UI_DATA_SOURCES).map(([id, definition]) => catalogSource(id, definition)),
    example: UI_EXAMPLE_SPEC as unknown as UiSpecJson,
  };
  return cached;
}

/** `spec` is anything at all: the validator, not the params schema, decides what is wrong with it. */
export const UiViewsValidateParamsSchema = z.strictObject({ spec: z.unknown() });
export type UiViewsValidateParams = z.infer<typeof UiViewsValidateParamsSchema>;

export const UiViewsValidateResultSchema = z.discriminatedUnion("valid", [
  z.object({
    valid: z.literal(true),
    /** The spec as the validator read it. */
    spec: UiSpecJsonSchema,
    /** Advice that does not refuse the spec (sentence case, no emoji). */
    warnings: z.array(UiSpecIssueSchema).max(UI_LIMITS.issues),
    asOf: z.string(),
  }),
  z.object({
    valid: z.literal(false),
    issues: z.array(UiSpecIssueSchema).min(1).max(UI_LIMITS.issues),
    asOf: z.string(),
  }),
]);
export type UiViewsValidateResult = z.infer<typeof UiViewsValidateResultSchema>;
