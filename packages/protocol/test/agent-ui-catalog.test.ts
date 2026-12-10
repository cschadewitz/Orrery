/**
 * The two catalogs of view spec v1 (#1965): every kind and source has a complete definition,
 * every field a source declares exists on the read model it projects, params are closed, and
 * `ui.catalog`'s body is plain data that describes exactly what the validator accepts.
 */
import { describe, expect, it } from "vitest";
import { z } from "zod";
import {
  AGENT_METHODS,
  NOTIFICATION_METHODS,
  PLAN_READ_METHODS,
  READ_METHODS,
  UI_CATALOG_METHODS,
  UI_COMPONENTS,
  UI_COMPONENT_KINDS,
  UI_DATA_SHAPES,
  UI_DATA_SOURCES,
  UI_DATA_SOURCE_IDS,
  UI_FIELD_TYPES,
  UI_ID_KINDS,
  UI_KIND_PATTERN,
  UI_LIMITS,
  UI_METHODS,
  UI_PRESENTATIONS,
  UI_PRESENTATIONS_FOR,
  UI_READ_METHODS,
  UI_SOURCE_PATTERN,
  UI_SPEC_MINORS,
  UI_SPEC_VERSION,
  UI_WINDOWS,
  UI_WINDOW_MS,
  UiCatalogBodySchema,
  UiViewsValidateResultSchema,
  uiCatalog,
  uiComponent,
  uiDataSource,
  validateUiSpec,
  type UiDataSourceDefinition,
  type UiShapeDefinition,
} from "@orrery/protocol";

const sources = Object.entries<UiDataSourceDefinition>(UI_DATA_SOURCES);
const shapesOf = (source: UiDataSourceDefinition) =>
  Object.entries<UiShapeDefinition | undefined>(source.shapes).filter(
    (entry): entry is [string, UiShapeDefinition] => entry[1] !== undefined,
  );

/** The schema at a dotted path of an object schema, looking through optional and nullable. */
function at(model: z.ZodType, path: string): z.ZodType | undefined {
  let schema: z.ZodType | undefined = model;
  for (const segment of path.split(".")) {
    while (schema instanceof z.ZodOptional || schema instanceof z.ZodNullable) schema = schema.unwrap() as z.ZodType;
    if (!(schema instanceof z.ZodObject)) return undefined;
    schema = (schema.shape as Record<string, z.ZodType>)[segment];
    if (!schema) return undefined;
  }
  while (schema instanceof z.ZodOptional || schema instanceof z.ZodNullable) schema = schema.unwrap() as z.ZodType;
  return schema;
}

describe("the component catalog", () => {
  it("holds the ten kinds of v1 and nothing that acts, links or loads", () => {
    expect([...UI_COMPONENT_KINDS].sort()).toEqual(
      ["bar-list", "grid", "key-value", "list", "note", "section", "stack", "stat", "status-counts", "table"].sort(),
    );
    for (const absent of [
      "button",
      "link",
      "image",
      "input",
      "form",
      "html",
      "markdown",
      "dialog",
      "menu",
      "tabs",
      "icon",
      "iframe",
    ])
      expect(uiComponent(absent)).toBeUndefined();
    for (const inherited of ["constructor", "toString", "__proto__", "hasOwnProperty"]) {
      expect(uiComponent(inherited)).toBeUndefined();
      expect(uiDataSource(inherited)).toBeUndefined();
    }
  });

  it.each(Object.entries(UI_COMPONENTS))("%s has a complete, strict definition", (kind, definition) => {
    expect(kind).toMatch(UI_KIND_PATTERN);
    expect(definition.since).toBeLessThanOrEqual(UI_SPEC_VERSION.minor);
    expect(definition.summary.length).toBeGreaterThan(10);
    // Strict: a key the props do not name is refused.
    expect(definition.props.safeParse({ style: "x" }).success).toBe(false);
    const props = Object.keys(definition.props.shape);
    for (const reserved of ["id", "kind", "children"]) expect(props).not.toContain(reserved);
    // A kind that draws data is bound by `data`, or by value references that name a binding.
    expect("data" in definition).toBe(!definition.children && kind !== "note");
    if ("data" in definition) {
      for (const shape of definition.data) expect(UI_DATA_SHAPES).toContain(shape);
      expect(props.includes("data") || props.includes("value")).toBe(true);
    }
    // No prop is a place for style, markup, a URL or a handler.
    for (const prop of props)
      expect(prop).toMatch(/^(?:columns|title|text|label|value|of|noun|data|empty|primary|status|meta|pairs)$/);
  });

  it("gives every field type its presentations, and no presentation to two types", () => {
    expect(Object.keys(UI_PRESENTATIONS_FOR).sort()).toEqual([...UI_FIELD_TYPES].sort());
    const used = Object.values(UI_PRESENTATIONS_FOR).flat();
    expect([...used].sort()).toEqual([...UI_PRESENTATIONS].sort());
    expect(UI_PRESENTATIONS_FOR.status).toEqual(["status"]);
    expect(UI_PRESENTATIONS_FOR.id).toEqual(["object"]);
    expect(UI_PRESENTATIONS_FOR.duration).toEqual(["duration"]);
  });
});

describe("the data-source catalog", () => {
  it("holds the twelve sources of v1, each reading the method and permission the design names", () => {
    expect(Object.fromEntries(sources.map(([id, source]) => [id, `${source.method} ${source.permission}`]))).toEqual({
      "runs.list": "runs.list runs.read",
      "runs.countByStatus": "runs.list runs.read",
      "runs.countByWorkflow": "runs.list runs.read",
      "run.steps": "runs.get runs.read",
      "inputs.list": "inputs.list runs.read",
      "agents.list": "agents.list agents.read",
      "agents.sessionSlots": "agents.list agents.read",
      "claims.list": "claims.list runs.read",
      "plans.list": "plans.list plan.read",
      "plan.items": "items.list plan.read",
      "plan.schedule": "schedule.get plan.read",
      "workflows.list": "workflows.list workflows.read",
    });
    expect(UI_DATA_SOURCE_IDS).toHaveLength(12);
  });

  it.each(sources)("%s reads an existing read method and names real notifications", (id, source) => {
    expect(id).toMatch(UI_SOURCE_PATTERN);
    expect([...READ_METHODS, ...PLAN_READ_METHODS, ...AGENT_METHODS] as string[]).toContain(source.method);
    expect(source.refreshOn.length).toBeGreaterThan(0);
    for (const method of source.refreshOn) expect(NOTIFICATION_METHODS as readonly string[]).toContain(method);
    expect(source.since).toBeLessThanOrEqual(UI_SPEC_VERSION.minor);
    expect(Object.keys(source.shapes).length).toBeGreaterThan(0);
  });

  it.each(sources)("%s declares only fields that exist on the read model it projects", (_, source) => {
    for (const [shape, definition] of shapesOf(source)) {
      expect(UI_DATA_SHAPES as readonly string[]).toContain(shape);
      expect(Object.keys(definition.fields).length).toBeGreaterThan(0);
      for (const [name, field] of Object.entries(definition.fields)) {
        const label = `${shape}.${name}`;
        expect(name, label).toMatch(/^[a-z][A-Za-z0-9]*$/);
        expect(field.description.length, label).toBeGreaterThan(5);
        expect(field.type === "id", label).toBe(field.idKind !== undefined);
        if (field.idKind) expect(UI_ID_KINDS, label).toContain(field.idKind);
        if (field.derive === "count") {
          // A group's count is counted from the caller's own rows, never read.
          expect(field.from, label).toBeUndefined();
          expect(shape, label).toBe("groups");
          continue;
        }
        if (field.from === undefined) {
          // Only the key of groups made from one record has no path: its values are `keyPaths`.
          expect(definition.key, label).toBe(name);
          expect(definition.keyPaths?.length, label).toBeGreaterThan(0);
          continue;
        }
        const target = at(definition.model, field.from);
        expect(target, `${label} from ${field.from}`).toBeDefined();
        if (field.derive === "length") expect(target, label).toBeInstanceOf(z.ZodArray);
        else expect(target, label).not.toBeInstanceOf(z.ZodArray);
        if (field.nameFrom) expect(at(definition.model, field.nameFrom), `${label} name`).toBeInstanceOf(z.ZodString);
      }
      if (shape === "rows") {
        expect(definition.max).toBe(UI_LIMITS.rows);
        expect(definition.default).toBe(UI_LIMITS.rowsDefault);
      }
      if (shape === "groups") {
        expect(Object.keys(definition.fields)).toContain(definition.key);
        expect(definition.fields.count).toMatchObject({ type: "count", derive: "count" });
        expect(definition.max).toBeLessThanOrEqual(UI_LIMITS.groups);
        for (const path of definition.keyPaths ?? [])
          expect(at(definition.model, path), path).toBeInstanceOf(z.ZodArray);
      }
    }
  });

  it("exposes free text in exactly one bounded field, and no body, output, detail or message", () => {
    const text = sources.flatMap(([id, source]) =>
      shapesOf(source).flatMap(([, shape]) =>
        Object.entries(shape.fields).flatMap(([name, field]) => (field.type === "text" ? [`${id}.${name}`] : [])),
      ),
    );
    expect(text).toEqual(["inputs.list.question"]);
    const paths = sources.flatMap(([, source]) =>
      shapesOf(source).flatMap(([, shape]) =>
        Object.values(shape.fields).flatMap((field) => [field.from, field.nameFrom]),
      ),
    );
    for (const path of paths)
      expect(path ?? "").not.toMatch(
        /message|detail|context|options|command|description|vars|body|path|reason|lastError|usage/i,
      );
  });

  it.each(sources)("%s takes closed params: enumerations, ids, booleans and fixed windows", (_, source) => {
    expect(source.params.safeParse({ text: "free" }).success).toBe(false);
    expect(source.params.safeParse({ sort: "createdAt desc" }).success).toBe(false);
    const schema = z.toJSONSchema(source.params) as {
      additionalProperties?: boolean;
      properties?: Record<
        string,
        { type?: string; enum?: string[]; pattern?: string; items?: { enum?: string[] }; maxItems?: number }
      >;
    };
    expect(schema.additionalProperties).toBe(false);
    for (const [name, property] of Object.entries(schema.properties ?? {})) {
      if (property.type === "boolean") continue;
      if (property.type === "array") {
        expect(property.items?.enum?.length, name).toBeGreaterThan(0);
        expect(property.maxItems, name).toBeLessThanOrEqual(UI_LIMITS.filterValues);
        continue;
      }
      expect(property.type, name).toBe("string");
      expect(property.enum !== undefined || property.pattern !== undefined, name).toBe(true);
      if (property.enum) expect(property.enum, name).toEqual([...UI_WINDOWS]);
    }
  });

  it("resolves every window to a length, and refuses a repeated filter value", () => {
    expect(Object.keys(UI_WINDOW_MS)).toEqual([...UI_WINDOWS]);
    expect(UI_WINDOW_MS.P7D).toBe(7 * 24 * 3600 * 1000);
    expect(UI_DATA_SOURCES["runs.list"].params.safeParse({ status: ["failed", "failed"] }).success).toBe(false);
    expect(UI_DATA_SOURCES["runs.list"].params.safeParse({ status: [] }).success).toBe(false);
    expect(UI_DATA_SOURCES["run.steps"].params.safeParse({}).success).toBe(false);
    expect(UI_DATA_SOURCES["plan.items"].params.safeParse({ planId: "plan_1", status: ["in-progress"] }).success).toBe(
      true,
    );
  });
});

describe("ui.catalog", () => {
  it("declares the two methods of 2.140, both reads", () => {
    expect(UI_CATALOG_METHODS).toEqual(["ui.catalog", "ui.views.validate"]);
    expect(UI_READ_METHODS).toEqual(expect.arrayContaining([...UI_CATALOG_METHODS]));
    expect(UI_METHODS).toEqual(expect.arrayContaining([...UI_READ_METHODS]));
  });

  it("is plain data that describes both registries, the limits and the accepted version", () => {
    const body = uiCatalog();
    expect(uiCatalog()).toBe(body);
    expect(UiCatalogBodySchema.parse(JSON.parse(JSON.stringify(body)))).toEqual(body);
    expect(body.spec).toEqual(UI_SPEC_VERSION);
    expect(body.minors).toEqual(UI_SPEC_MINORS);
    expect(body.limits).toEqual(UI_LIMITS);
    expect(body.components.map((component) => component.kind)).toEqual(Object.keys(UI_COMPONENTS));
    expect(body.sources.map((source) => source.id)).toEqual(Object.keys(UI_DATA_SOURCES));
    for (const component of body.components) {
      expect(component.props).toMatchObject({ type: "object", additionalProperties: false });
      expect(component.props.$schema).toBeUndefined();
    }
    for (const source of body.sources) {
      expect(source.params).toMatchObject({ type: "object", additionalProperties: false });
      // Where a value is read from is the daemon's business; a designer gets name, type and a line.
      expect(JSON.stringify(source.shapes)).not.toMatch(/"(?:from|nameFrom|model|derive|keyPaths)"/);
    }
    expect(body.sources.find((source) => source.id === "runs.list")?.shapes.rows?.fields.run).toEqual({
      type: "id",
      idKind: "run",
      description: "The run, by name.",
    });
    // Small enough to hand to a model whole.
    expect(JSON.stringify(body).length).toBeLessThan(48 * 1024);
  });

  it("hands out an example this same build accepts", () => {
    const result = validateUiSpec(uiCatalog().example);
    expect(result.ok && result.warnings).toEqual([]);
  });

  it("types the validate answer as a spec with warnings, or the issues to fix", () => {
    const asOf = "2026-12-10T00:00:00.000Z";
    expect(
      UiViewsValidateResultSchema.safeParse({ valid: true, spec: uiCatalog().example, warnings: [], asOf }).success,
    ).toBe(true);
    expect(UiViewsValidateResultSchema.safeParse({ valid: false, issues: [], asOf }).success).toBe(false);
    expect(
      UiViewsValidateResultSchema.safeParse({
        valid: false,
        issues: [{ path: "root", code: "unknown-kind", message: "x" }],
        asOf,
      }).success,
    ).toBe(true);
  });
});
