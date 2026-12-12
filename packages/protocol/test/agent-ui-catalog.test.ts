/**
 * The two catalogs of view spec v1 (#1965): every kind and source has a complete definition,
 * every field a source declares exists on the read model it projects, params are closed, and
 * `ui.catalog`'s body is plain data that describes exactly what the validator accepts.
 *
 * Spec 1.1 (#1976) is held to the same rules: its four sources and three kinds are marked
 * `since: 1`, and nothing it adds is a place for a colour, an axis, a link or prose.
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
  UI_TIME_BUCKETS,
  UI_TIME_FIELDS,
  UI_TIME_WINDOWS,
  UI_WINDOWS,
  UI_WINDOW_MS,
  UiCatalogBodySchema,
  UiTimeBucketSchema,
  UiViewsValidateResultSchema,
  DISPLAY_STATUSES,
  WorkflowNodeViewSchema,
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

/**
 * The schema at a dotted path of an object schema, looking through optional and nullable. In a
 * discriminated union (a dependency's target) it is the key of the first option that has it.
 */
function at(model: z.ZodType, path: string): z.ZodType | undefined {
  let schema: z.ZodType | undefined = model;
  for (const segment of path.split(".")) {
    while (schema instanceof z.ZodOptional || schema instanceof z.ZodNullable) schema = schema.unwrap() as z.ZodType;
    const options: z.ZodType[] = schema instanceof z.ZodDiscriminatedUnion ? (schema.options as z.ZodType[]) : [schema];
    schema = options
      .map((option) =>
        option instanceof z.ZodObject ? (option.shape as Record<string, z.ZodType>)[segment] : undefined,
      )
      .find((found) => found !== undefined);
    if (!schema) return undefined;
  }
  while (schema instanceof z.ZodOptional || schema instanceof z.ZodNullable) schema = schema.unwrap() as z.ZodType;
  return schema;
}

describe("the component catalog", () => {
  it("holds the ten kinds of v1, the three of 1.1, and nothing that acts, links or loads", () => {
    const since = (minor: number) =>
      UI_COMPONENT_KINDS.filter((kind) => UI_COMPONENTS[kind].since === minor).sort() as string[];
    expect(since(0)).toEqual(
      ["bar-list", "grid", "key-value", "list", "note", "section", "stack", "stat", "status-counts", "table"].sort(),
    );
    expect(since(1)).toEqual(["dependency-graph", "timeline", "workflow-graph"]);
    expect(UI_COMPONENT_KINDS).toHaveLength(13);
    // What each minor added is written down, one line a minor, up to the one this build writes.
    expect(UI_SPEC_MINORS.map((entry) => entry.minor)).toEqual([0, 1]);
    expect(UI_SPEC_VERSION.minor).toBe(1);
    for (const kind of since(1)) expect(UI_SPEC_MINORS[1]!.added).toContain(kind);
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
      "chart",
      "canvas",
      "svg",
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
      // By `data`, by value references, or (a 1.1 graph) by one binding for each part it draws.
      expect(["data", "value", "nodes", "items"].some((prop) => props.includes(prop))).toBe(true);
    }
    // No prop is a place for style, markup, a URL or a handler: no axis, scale, colour or layout either.
    for (const prop of props)
      expect(prop).toMatch(
        /^(?:columns|title|text|label|value|of|noun|data|empty|primary|status|meta|pairs|nodes|edges|steps|items)$/,
      );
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
  it("holds the twelve sources of v1 and the four of 1.1, each reading the method and permission the design names", () => {
    expect(Object.fromEntries(sources.map(([id, source]) => [id, `${source.method} ${source.permission}`]))).toEqual({
      "runs.countByTime": "runs.list runs.read",
      "plan.dependencies": "dependencies.list plan.read",
      "workflow.nodes": "workflows.get workflows.read",
      "workflow.edges": "workflows.get workflows.read",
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
    expect(UI_DATA_SOURCE_IDS).toHaveLength(16);
    const added = sources.filter(([, source]) => source.since === 1).map(([id]) => id);
    expect(added.sort()).toEqual(["plan.dependencies", "runs.countByTime", "workflow.edges", "workflow.nodes"]);
    for (const id of added) expect(UI_SPEC_MINORS[1]!.added).toContain(id);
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
        expect(definition.max).toBeLessThanOrEqual(UI_LIMITS.rows);
        expect(definition.default).toBeLessThanOrEqual(definition.max!);
        if (source.since === 0) {
          expect(definition.max).toBe(UI_LIMITS.rows);
          expect(definition.default).toBe(UI_LIMITS.rowsDefault);
        }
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

  it("exposes free text in exactly two bounded fields, and no body, output, detail or message", () => {
    const text = sources.flatMap(([id, source]) =>
      shapesOf(source).flatMap(([, shape]) =>
        Object.entries(shape.fields).flatMap(([name, field]) => (field.type === "text" ? [`${id}.${name}`] : [])),
      ),
    );
    // A gate's question, and (1.1) the name an author gave a workflow node: a name, as an id's is.
    expect(text).toEqual(["inputs.list.question", "workflow.nodes.name"]);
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
      // A string is an id by pattern, or one of the fixed sets: never open text.
      if (property.enum)
        expect([[...UI_WINDOWS], [...UI_TIME_WINDOWS], [...UI_TIME_FIELDS]], name).toContainEqual(property.enum);
    }
  });

  it("fixes a bucket for every window a count over time may cover, never more than the bucket limit", () => {
    expect(Object.keys(UI_TIME_BUCKETS)).toEqual([...UI_TIME_WINDOWS]);
    for (const window of UI_TIME_WINDOWS) {
      const { bucketMs, buckets } = UI_TIME_BUCKETS[window];
      expect(UI_WINDOWS).toContain(window);
      expect(bucketMs * buckets, window).toBe(UI_WINDOW_MS[window]);
      expect(buckets, window).toBeLessThanOrEqual(UI_LIMITS.timeBuckets);
      // By the hour or by the day, and nothing finer.
      expect([3_600_000, 86_400_000], window).toContain(bucketMs);
    }
    const time = UI_DATA_SOURCES["runs.countByTime"];
    expect(time.shapes.rows.max).toBe(UI_LIMITS.timeBuckets);
    expect(time.params.safeParse({}).success).toBe(false);
    expect(time.params.safeParse({ window: "PT1H" }).success).toBe(false);
    expect(time.params.safeParse({ window: "P7D", by: "finished", roots: true }).success).toBe(true);
    for (const refused of [{ status: ["failed"] }, { createdWithin: "P1D" }, { bucket: "PT1H" }, { buckets: 500 }])
      expect(time.params.safeParse({ window: "P7D", ...refused }).success).toBe(false);
    // A bucket is its edges, a total and one count for each of the eight statuses.
    expect(Object.keys(time.shapes.rows.fields)).toEqual(["start", "end", "total", ...DISPLAY_STATUSES]);
    expect(Object.keys(UiTimeBucketSchema.shape)).toEqual(Object.keys(time.shapes.rows.fields));
  });

  it("reads a workflow as its top-level nodes and edges, never a node's configuration", () => {
    const nodes = UI_DATA_SOURCES["workflow.nodes"].shapes.rows;
    const edges = UI_DATA_SOURCES["workflow.edges"].shapes.rows;
    expect(Object.values(nodes.fields).map((field) => field.from)).toEqual(["id", "type", "name"]);
    expect(Object.values(edges.fields).map((field) => field.from)).toEqual(["from", "to"]);
    // The head a view reads is part of the node view, and takes a whole node without its `fields`.
    const node = { id: "build", type: "agent", name: "Build it", fields: { prompt: "x" }, nested: [] };
    expect(WorkflowNodeViewSchema.safeParse(node).success).toBe(true);
    expect(nodes.model.parse(node)).toEqual({ id: "build", type: "agent", name: "Build it" });
    for (const params of [
      {},
      { workflowId: "a", version: "2" },
      { workflowId: "a b" },
      { workflowId: "a", fields: true },
    ])
      expect(UI_DATA_SOURCES["workflow.nodes"].params.safeParse(params).success).toBe(false);
    expect(UI_DATA_SOURCES["workflow.edges"].params.safeParse({ workflowId: "ai-sdlc::review-loop" }).success).toBe(
      true,
    );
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
      for (const shape of Object.values(source.shapes)) {
        if (!shape) continue;
        expect(Object.keys(shape).filter((key) => !["fields", "max", "default", "key"].includes(key))).toEqual([]);
        for (const field of Object.values(shape.fields))
          expect(Object.keys(field).filter((key) => !["type", "idKind", "description"].includes(key))).toEqual([]);
      }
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
