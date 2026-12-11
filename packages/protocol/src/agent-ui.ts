/**
 * Agent-designed UI over the daemon (protocol 2.140 to 2.145, #1965, #1967, #1968, #1972, #1973
 * and #1976; incubating flag `agent-ui`, ADR 0016).
 *
 * What a view may be made of (2.140, `ui.read`):
 * - `ui.catalog`: both catalogs as JSON Schema (the component kinds with their props, the data
 *   sources with their params and typed fields), the limits, the spec version the daemon accepts
 *   and one worked example. A designer, person or agent, designs against exactly what this
 *   daemon will accept.
 * - `ui.views.validate`: `validateUiSpec` over the wire. It answers the parsed spec with any
 *   warnings, or the issues to fix. It stores nothing and reads no data.
 *
 * A person's own views (2.141):
 * - `ui.views.list` and `ui.views.get` (`ui.read`): the caller's views, and one revision's spec
 *   with the view's history.
 * - `ui.views.save` (`ui.write`): a new view, or a new revision of one. A save never changes
 *   which revision the person sees.
 * - `ui.views.activate`, `ui.views.pin`, `ui.views.unpin`, `ui.views.rename`, `ui.views.delete`
 *   (`ui.write`): the person's own choices.
 *
 * A view belongs to the principal whose credential saved it. No params name an owner, and a view
 * that is another principal's answers exactly as one that does not exist: `UI_VIEW_INVALID`
 * with `details.reason: "missing"`.
 *
 * A view's data (2.142, #1968):
 * - `ui.data.query` (`ui.read`): the bindings of one stored revision of the caller's own view,
 *   each read as the caller. Declared in agent-ui-data.ts beside the shapes it answers.
 *
 * A person's comments on a view (2.143, #1972):
 * - `ui.feedback.list` (`ui.read`): the comments on one of the caller's own views, each anchored
 *   to the revision it was written on and optionally to one of that revision's components.
 * - `ui.feedback.add` and `ui.feedback.resolve` (`ui.write`): the person's own acts. A comment is
 *   always recorded as the person's; no tool surface writes or resolves one.
 * - `ui.views.save` may name the open comments a revision addresses (`addresses`). That marks
 *   each "addressed in revision n" and resolves nothing: the person resolves a comment, or leaves
 *   it open.
 *
 * An agent's tools (2.144, #1973), no new method:
 * - The shared tool registry (operator-tools.ts) offers `get_ui_catalog`, `validate_ui_view`,
 *   `list_ui_views`, `get_ui_view` and `propose_ui_view` over the methods above. A proposal is
 *   `ui.views.save` with `surface: "tool"`, which the tool's host sets and the model cannot.
 * - A tool surface states the route a revision arrived by (`via`), and may name the coordinator
 *   thread it came from; the view then says which thread it belongs to (`threadId`), and
 *   `ui.views.list` filters by it.
 *
 * The methods are in `hello.methods` only while the flag is on: with it off they answer as an
 * unknown method does, so an older client and a newer daemon with the flag off see nothing new.
 * A `--read-only` daemon lists the reads only.
 *
 * A spec travels as plain JSON in both directions, never as a typed tree: the side that
 * receives one runs `validateUiSpec` itself before it uses it.
 */
import { z } from "zod";
import {
  UI_VIEW_LIMITS,
  UiSpecDigestSchema,
  UiViewAuthorSchema,
  UiViewIdSchema,
  UiViewStatusSchema,
} from "@orrery/core/schemas";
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
import {
  UI_COUNT_FIELD,
  UI_DATA_LIMITS,
  UI_LIMITS,
  UI_SPEC_VERSION,
  UI_WINDOWS,
  UiIdSchema,
  UiRefIdSchema,
  uiText,
} from "./agent-ui-limits.js";
import { UiSpecIssueSchema } from "./agent-ui-spec.js";
import { ProtocolVersionSchema } from "./version.js";

export const UI_CATALOG_METHOD = "ui.catalog";
export const UI_VIEWS_VALIDATE_METHOD = "ui.views.validate";

export const UI_VIEWS_LIST_METHOD = "ui.views.list";
export const UI_VIEWS_GET_METHOD = "ui.views.get";
export const UI_VIEWS_SAVE_METHOD = "ui.views.save";
export const UI_VIEWS_ACTIVATE_METHOD = "ui.views.activate";
export const UI_VIEWS_PIN_METHOD = "ui.views.pin";
export const UI_VIEWS_UNPIN_METHOD = "ui.views.unpin";
export const UI_VIEWS_RENAME_METHOD = "ui.views.rename";
export const UI_VIEWS_DELETE_METHOD = "ui.views.delete";

export const UI_FEEDBACK_LIST_METHOD = "ui.feedback.list";
export const UI_FEEDBACK_ADD_METHOD = "ui.feedback.add";
export const UI_FEEDBACK_RESOLVE_METHOD = "ui.feedback.resolve";

/** The methods that read nothing a person stored: listed whenever the flag is on. */
export const UI_CATALOG_METHODS = [UI_CATALOG_METHOD, UI_VIEWS_VALIDATE_METHOD] as const;
/** The reads of a person's own views (2.141): listed by a daemon that keeps views. */
export const UI_VIEW_READ_METHODS = [UI_VIEWS_LIST_METHOD, UI_VIEWS_GET_METHOD] as const;
/**
 * A view's data (2.142, #1968): `ui.data.query`, declared in agent-ui-data.ts beside the shapes
 * it answers. Listed by a daemon that keeps views, `--read-only` included.
 */
export const UI_DATA_METHODS = [UI_DATA_QUERY_METHOD] as const;
/**
 * Why `ui.data.query` refused a whole call (2.142): `details.reason` of a `UI_VIEW_INVALID`
 * error. The first three are the view methods' own (`UI_VIEW_REFUSALS`), met while reading the
 * revision; `binding-missing` is a binding id the revision does not declare, named in
 * `details.binding`, and nothing was read. A binding the caller may not read is not a refusal:
 * it is that binding's `state` in the answer.
 *
 * Past the rate limit the error is `UI_RATE_LIMITED` instead, with `details.retryable: true`,
 * `details.retryAfterMs` and `details.limit` (calls a minute).
 */
export const UI_DATA_QUERY_REFUSALS = ["missing", "revision-missing", "spec", "binding-missing"] as const;
export type UiDataQueryRefusalReason = (typeof UI_DATA_QUERY_REFUSALS)[number];
/** Reading the comments on a view (2.143, #1972): listed by a daemon that keeps views. */
export const UI_FEEDBACK_READ_METHODS = [UI_FEEDBACK_LIST_METHOD] as const;
/** Writing and resolving a comment (2.143, #1972): the person's own acts. */
export const UI_FEEDBACK_WRITE_METHODS = [UI_FEEDBACK_ADD_METHOD, UI_FEEDBACK_RESOLVE_METHOD] as const;
/** Every `ui.*` method that needs `ui.read`. */
export const UI_READ_METHODS = [
  ...UI_CATALOG_METHODS,
  ...UI_VIEW_READ_METHODS,
  ...UI_DATA_METHODS,
  ...UI_FEEDBACK_READ_METHODS,
] as const;
/** Every `ui.*` method that needs `ui.write` (2.141, 2.143). A `--read-only` daemon lists none. */
export const UI_WRITE_METHODS = [
  UI_VIEWS_SAVE_METHOD,
  UI_VIEWS_ACTIVATE_METHOD,
  UI_VIEWS_PIN_METHOD,
  UI_VIEWS_UNPIN_METHOD,
  UI_VIEWS_RENAME_METHOD,
  UI_VIEWS_DELETE_METHOD,
  ...UI_FEEDBACK_WRITE_METHODS,
] as const;
/** Every `ui.*` method this protocol version declares. */
export const UI_METHODS = [...UI_READ_METHODS, ...UI_WRITE_METHODS] as const;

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

/**
 * What the daemon keeps of a person's views (2.141, #1967). The per-view bounds are the
 * journal's (`UI_VIEW_LIMITS` in core); the per-owner ones are the view service's.
 */
export const UI_VIEW_QUOTAS = Object.freeze({
  /** The views one owner holds, drafts and kept together. */
  views: 100,
  /** The drafts one owner holds. */
  drafts: 20,
  /** The revisions one view holds; past it the oldest that is neither current nor latest is dropped. */
  revisions: UI_VIEW_LIMITS.revisions,
  /** A draft nobody kept is removed this many days after it last changed. */
  draftDays: 14,
  /** A revision's change note, in characters. */
  noteChars: UI_VIEW_LIMITS.noteChars,
  /** One comment's text, in characters (2.143). */
  feedbackChars: UI_VIEW_LIMITS.feedbackChars,
  /**
   * The comments one view holds, open and resolved together (2.143). Past it the oldest resolved
   * one is dropped; when every one is still open, a new comment is refused.
   */
  feedback: UI_VIEW_LIMITS.feedback,
  /** The comments one revision may say it addresses (2.143). */
  addresses: UI_VIEW_LIMITS.addresses,
});

/**
 * Why a view method refused: `details.reason` of a `UI_VIEW_INVALID` error.
 *
 * - `missing`: no such view for this caller. A view that is another principal's, one that was
 *   deleted and an id nobody ever used all answer this, with the same message.
 * - `spec`: the spec does not validate. `details.issues` holds the validator's issues, and
 *   nothing was written.
 * - `revision-stale`: `expectedRevision` is not the view's latest. `details.latestRevision` and
 *   `details.currentRevision` say where the view is; read it again and save over that.
 * - `revision-missing`: the view holds no such revision (never written, or dropped by the quota).
 * - `quota`: over a bound in `UI_VIEW_QUOTAS`. `details.limit` names the bound, and `details.quota`
 *   which one (`views`, `drafts` or, from 2.143, `feedback`), when the service holds it.
 * - `unchanged`: the call would change nothing (already pinned, already current and kept, the
 *   same title, the same spec as the latest revision, a comment already resolved).
 * - `feedback-missing` (2.143): the view holds no such comment, or a save's `addresses` names one
 *   that is not open. `details.feedbackId` names it, and nothing was written.
 */
export const UI_VIEW_REFUSALS = [
  "missing",
  "spec",
  "revision-stale",
  "revision-missing",
  "quota",
  "unchanged",
  "feedback-missing",
] as const;
export type UiViewRefusalReason = (typeof UI_VIEW_REFUSALS)[number];

/**
 * Why a feedback method refused (2.143): `details.reason` of a `UI_VIEW_INVALID` error. All but
 * one are the view methods' own (`UI_VIEW_REFUSALS`). `node-missing` is `ui.feedback.add` naming
 * a `nodeId` the revision's spec does not hold (`details.viewId`, `details.revision`,
 * `details.nodeId`); nothing was written.
 */
export const UI_FEEDBACK_REFUSALS = [
  "missing",
  "revision-missing",
  "node-missing",
  "feedback-missing",
  "quota",
  "unchanged",
] as const;
export type UiFeedbackRefusalReason = (typeof UI_FEEDBACK_REFUSALS)[number];

/** A view's title as a person may set it: one line under the spec's text rules. */
export const UiViewTitleParamSchema = uiText(UI_LIMITS.titleChars);
/** A change note: what this revision changes, in the author's words. Up to eight lines. */
export const UiViewNoteParamSchema = uiText(UI_VIEW_QUOTAS.noteChars, { multiline: true });

const RevisionNumber = z.number().int().positive();

/**
 * A comment's id (2.143): the id of the journal event that recorded it, `vev_` and a ULID. Minted
 * by the daemon; a client only ever echoes one it was given.
 */
export const UiFeedbackIdSchema = z.string().regex(/^vev_[0-9A-HJKMNP-TV-Z]{26}$/, "not a feedback id");

/**
 * The tool surfaces a revision may arrive by (2.144): the MCP operator adapter and the daemon's
 * own coordinator. What `ui.views.save` accepts as `via.route`. A reader takes any route word
 * (`UiViewAuthorSchema`), so a later surface does not break it.
 */
export const UI_VIEW_ROUTES = ["mcp", "coordinator"] as const;
export const UiViewRouteParamSchema = z.enum(UI_VIEW_ROUTES);
export type UiViewRoute = z.infer<typeof UiViewRouteParamSchema>;

/**
 * How a tool surface says a revision reached the daemon (2.144): the route, and for the
 * coordinator the thread and the approved action it came through. Stated by the surface's own
 * adapter about the caller's own view; it describes the record and grants nothing.
 */
export const UiViewViaParamSchema = z.strictObject({
  route: UiViewRouteParamSchema,
  threadId: UiRefIdSchema.optional(),
  actionId: UiRefIdSchema.optional(),
});
export type UiViewViaParam = z.infer<typeof UiViewViaParamSchema>;

/** One revision without its spec: what a history lists. */
export const UiViewRevisionInfoSchema = z.object({
  number: RevisionNumber,
  /** `sha256:` and the hex digest of the spec's canonical JSON. Two revisions with one digest are one spec. */
  digest: UiSpecDigestSchema,
  /**
   * Who saved it, as the daemon recorded it from the authenticated call: `person` for a person's
   * own client, `agent` for a tool surface acting for them. From 2.144 an agent's `via` names
   * the route the revision arrived by (`mcp`, `coordinator`) and, for the coordinator, the thread.
   */
  author: UiViewAuthorSchema,
  at: z.string(),
  note: z.string().optional(),
  /**
   * The comments this revision said it addresses (2.143), by feedback id; absent when it named
   * none. A comment named here may since have been resolved or dropped.
   */
  addresses: z.array(z.string()).max(UI_VIEW_QUOTAS.addresses).optional(),
});
export type UiViewRevisionInfo = z.infer<typeof UiViewRevisionInfoSchema>;

/** A view without any spec: what a list shows. */
export const UiViewSummarySchema = z.object({
  id: UiViewIdSchema,
  title: z.string(),
  /** `draft` until its owner keeps it (by activating a revision or pinning). */
  status: UiViewStatusSchema,
  pinned: z.boolean(),
  /** The revision the person sees. Only their own `ui.views.activate` moves it. */
  currentRevision: RevisionNumber,
  /** The newest revision saved. Greater than `currentRevision` while a proposal waits. */
  latestRevision: RevisionNumber,
  /** Who saved the latest revision, and when. */
  latest: z.object({ author: UiViewAuthorSchema, at: z.string() }),
  /** The view journal's last sequence number: what `ui.changed` names. */
  seq: z.number().int().nonnegative(),
  createdAt: z.string(),
  updatedAt: z.string(),
  /** A draft only: when the daemon removes it unless it is kept or changed first. */
  expiresAt: z.string().optional(),
  /**
   * How many comments on the view nobody resolved yet (2.143), addressed ones included. Absent
   * from a daemon before 2.143; a daemon from 2.143 on always sends it.
   */
  openFeedback: z.number().int().nonnegative().optional(),
  /**
   * The coordinator thread the view belongs to (2.144): the thread of the newest revision the
   * view holds that a tool surface saved with one. Absent for a view no thread proposed.
   */
  threadId: z.string().max(256).optional(),
});
export type UiViewSummary = z.infer<typeof UiViewSummarySchema>;

export const UiViewsListParamsSchema = z.strictObject({
  status: UiViewStatusSchema.optional(),
  pinned: z.boolean().optional(),
  /** Only the views that belong to this coordinator thread (2.144). */
  threadId: UiRefIdSchema.optional(),
});
export type UiViewsListParams = z.infer<typeof UiViewsListParamsSchema>;

export const UiViewsListResultSchema = z.object({
  /** The caller's own views, most recently changed first. Never another principal's. */
  views: z.array(UiViewSummarySchema).max(UI_VIEW_QUOTAS.views),
  quotas: z.object({
    views: z.number().int(),
    drafts: z.number().int(),
    revisions: z.number().int(),
    draftDays: z.number().int(),
  }),
  asOf: z.string(),
});
export type UiViewsListResult = z.infer<typeof UiViewsListResultSchema>;

export const UiViewsGetParamsSchema = z.strictObject({
  viewId: UiViewIdSchema,
  /** Which revision's spec to answer; the current one when absent. */
  revision: RevisionNumber.optional(),
});
export type UiViewsGetParams = z.infer<typeof UiViewsGetParamsSchema>;

export const UiViewsGetResultSchema = z.object({
  view: UiViewSummarySchema,
  revision: UiViewRevisionInfoSchema.extend({
    /** The spec as stored. Validate it before use, as with any spec. */
    spec: UiSpecJsonSchema,
    /**
     * Present when this daemon's validator no longer accepts the stored spec (it was saved by a
     * build with a newer catalog). A client draws nothing from a spec that carries issues.
     */
    issues: z.array(UiSpecIssueSchema).max(UI_LIMITS.issues).optional(),
  }),
  /** Every revision the view still holds, oldest first, without specs. */
  history: z.array(UiViewRevisionInfoSchema).max(UI_VIEW_QUOTAS.revisions),
  asOf: z.string(),
});
export type UiViewsGetResult = z.infer<typeof UiViewsGetResultSchema>;

/**
 * `ui.views.save`. Without `viewId` it creates a view: a draft whose first revision is current,
 * titled by the spec's `title`. With `viewId` it appends a revision, and `expectedRevision` must
 * be the view's latest as the writer read it.
 *
 * The spec is validated with `validateUiSpec` first. A save never moves the current revision,
 * whoever makes it: the person does that with `ui.views.activate`.
 *
 * From 2.143 a new revision may name the open comments it addresses (`addresses`). Each is then
 * marked `addressedIn` this revision and stays open: only the person resolves a comment. One
 * that is not an open comment of this view refuses the whole save (`feedback-missing`).
 */
export const UiViewsSaveParamsSchema = z
  .strictObject({
    viewId: UiViewIdSchema.optional(),
    expectedRevision: RevisionNumber.optional(),
    /** Any JSON; the validator decides. */
    spec: z.unknown(),
    note: UiViewNoteParamSchema.optional(),
    /** Feedback ids of open comments on this view that the revision addresses (2.143). */
    addresses: z
      .array(UiFeedbackIdSchema)
      .min(1)
      .max(UI_VIEW_QUOTAS.addresses)
      .refine((ids) => new Set(ids).size === ids.length, { message: "a revision addresses a comment once" })
      .optional(),
    /**
     * Set to `tool` by a tool surface (an agent's tool call made for the person): the revision
     * is recorded as agent-authored. A tool surface's own adapter sets it, never the model. It
     * can only lower what the record claims: absent, the revision is recorded as the person's.
     */
    surface: z.literal("tool").optional(),
    /**
     * The route a tool surface's revision arrived by (2.144). Only with `surface: "tool"`, and
     * set by the surface's own adapter like it: a person's own save has no route.
     */
    via: UiViewViaParamSchema.optional(),
  })
  .refine((params) => (params.viewId === undefined) === (params.expectedRevision === undefined), {
    message: "give viewId and expectedRevision together to add a revision, or neither to create a view",
  })
  .refine((params) => params.addresses === undefined || params.viewId !== undefined, {
    message: "only a new revision of a view addresses comments; a new view has none",
  })
  .refine((params) => params.via === undefined || params.surface === "tool", {
    message: "only a tool surface's save says how it arrived; give via with surface",
  });
export type UiViewsSaveParams = z.infer<typeof UiViewsSaveParamsSchema>;

/**
 * What `propose_ui_view` takes (2.144, #1973): `ui.views.save` as a model may call it. It has no
 * `surface` and no `via`: the tool's host adds both to the call (`OperatorToolDefinition.fixed`),
 * so a proposal is always recorded as agent-authored and no argument can say otherwise.
 */
export const UiProposeViewParamsSchema = z
  .strictObject({
    /** The view to revise, with `expectedRevision`; neither, to propose a new view (a draft). */
    viewId: UiViewIdSchema.optional(),
    /** The view's latest revision as the proposer read it. */
    expectedRevision: RevisionNumber.optional(),
    /** The view spec. Validate it first with `validate_ui_view`. */
    spec: z.unknown(),
    /** What this revision changes, in a few plain words. */
    note: UiViewNoteParamSchema.optional(),
    /** Ids of open comments on the view that this revision addresses. */
    addresses: z
      .array(UiFeedbackIdSchema)
      .min(1)
      .max(UI_VIEW_QUOTAS.addresses)
      .refine((ids) => new Set(ids).size === ids.length, { message: "a revision addresses a comment once" })
      .optional(),
  })
  .refine((params) => (params.viewId === undefined) === (params.expectedRevision === undefined), {
    message: "give viewId and expectedRevision together to add a revision, or neither to create a view",
  })
  .refine((params) => params.addresses === undefined || params.viewId !== undefined, {
    message: "only a new revision of a view addresses comments; a new view has none",
  });
export type UiProposeViewParams = z.infer<typeof UiProposeViewParamsSchema>;

export const UiViewsSaveResultSchema = z.object({
  /** The view after the save; `status` says whether it is still a draft. */
  view: UiViewSummarySchema,
  /** The revision this call wrote. */
  revision: RevisionNumber,
  created: z.boolean(),
  /** Advice from the validator that did not refuse the spec. */
  warnings: z.array(UiSpecIssueSchema).max(UI_LIMITS.issues),
  asOf: z.string(),
});
export type UiViewsSaveResult = z.infer<typeof UiViewsSaveResultSchema>;

/** `ui.views.activate`: make a revision the one the person sees. Keeps a draft. */
export const UiViewsActivateParamsSchema = z.strictObject({ viewId: UiViewIdSchema, revision: RevisionNumber });
export type UiViewsActivateParams = z.infer<typeof UiViewsActivateParamsSchema>;

/** `ui.views.pin` (which keeps a draft) and `ui.views.unpin`. */
export const UiViewsPinParamsSchema = z.strictObject({ viewId: UiViewIdSchema });
export type UiViewsPinParams = z.infer<typeof UiViewsPinParamsSchema>;

export const UiViewsRenameParamsSchema = z.strictObject({ viewId: UiViewIdSchema, title: UiViewTitleParamSchema });
export type UiViewsRenameParams = z.infer<typeof UiViewsRenameParamsSchema>;

/** What activate, pin, unpin and rename answer: the view after the change. */
export const UiViewResultSchema = z.object({ view: UiViewSummarySchema, asOf: z.string() });
export type UiViewResult = z.infer<typeof UiViewResultSchema>;

export const UiViewsDeleteParamsSchema = z.strictObject({ viewId: UiViewIdSchema });
export type UiViewsDeleteParams = z.infer<typeof UiViewsDeleteParamsSchema>;

export const UiViewsDeleteResultSchema = z.object({
  viewId: UiViewIdSchema,
  /** Journal events whose copy of the view's title, specs, notes and comments this call emptied. */
  purged: z.number().int().nonnegative(),
  /** Where copies may remain, which the daemon cannot reach. */
  remains: z.array(z.enum(["backups", "exported-copies"])),
  asOf: z.string(),
});
export type UiViewsDeleteResult = z.infer<typeof UiViewsDeleteResultSchema>;

/**
 * A person's comments on a view (2.143, #1972).
 *
 * A comment is anchored to the revision it was written on and, optionally, to one component of
 * that revision by its node id. Node ids are the spec's own (`UiIdSchema`), so a comment on
 * revision 2's `active-table` still points at `active-table` in revision 3 when that revision
 * keeps the id. A client drawing another revision anchors a comment to the node of the same id
 * when the revision has one, and to the view as a whole when it does not; the daemon stores the
 * anchor as written and never moves it.
 *
 * A comment is **open** until its owner resolves it (`resolvedAt`). A later revision may say it
 * addresses the comment (`ui.views.save`, `addresses`): the comment then carries `addressedIn`
 * and is still open. Nothing reopens a resolved comment; a person who disagrees with how one was
 * addressed leaves it open or writes another.
 *
 * The text is the person's own words, under the spec's text rules (`uiText`): NFC, trimmed, at
 * most `UI_VIEW_QUOTAS.feedbackChars` characters and `UI_LIMITS.noteLines` lines broken with
 * `\n`, and no control, bidirectional, zero-width or other invisible character, so what an agent
 * later reads is what the person saw. A client normalizes and trims before it sends.
 */
export const UiFeedbackTextParamSchema = uiText(UI_VIEW_QUOTAS.feedbackChars, { multiline: true });

/** One comment, as the daemon answers it. */
export const UiViewFeedbackItemSchema = z.object({
  /** The feedback id: what `ui.feedback.resolve` and a save's `addresses` name. */
  id: z.string(),
  /** The revision it was written on. The view may no longer hold that revision. */
  revision: RevisionNumber,
  /** The component it points at, by node id in that revision's spec; the whole view when absent. */
  nodeId: z.string().optional(),
  text: z.string(),
  /** Who wrote it, as the daemon recorded it from the authenticated call: always a `person`. */
  author: UiViewAuthorSchema,
  at: z.string(),
  /** The latest revision that said it addresses this comment. It is still open. */
  addressedIn: RevisionNumber.optional(),
  /** When its owner resolved it; absent while it is open. */
  resolvedAt: z.string().optional(),
});
export type UiViewFeedbackItem = z.infer<typeof UiViewFeedbackItemSchema>;

/** `ui.feedback.list`: the comments on one of the caller's own views. */
export const UiFeedbackListParamsSchema = z.strictObject({
  viewId: UiViewIdSchema,
  /** `true`: only the open ones. `false`: only the resolved ones. Absent: both. */
  open: z.boolean().optional(),
});
export type UiFeedbackListParams = z.infer<typeof UiFeedbackListParamsSchema>;

export const UiFeedbackListResultSchema = z.object({
  /** The view the comments are on, with its current and latest revision and its open count. */
  view: UiViewSummarySchema,
  /** Oldest first. */
  feedback: z.array(UiViewFeedbackItemSchema).max(UI_VIEW_QUOTAS.feedback),
  asOf: z.string(),
});
export type UiFeedbackListResult = z.infer<typeof UiFeedbackListResultSchema>;

/**
 * `ui.feedback.add`: comment on a revision the view holds, or on one of its components.
 * `nodeId` must be a node of that revision's spec.
 */
export const UiFeedbackAddParamsSchema = z.strictObject({
  viewId: UiViewIdSchema,
  revision: RevisionNumber,
  nodeId: UiIdSchema.optional(),
  text: UiFeedbackTextParamSchema,
});
export type UiFeedbackAddParams = z.infer<typeof UiFeedbackAddParamsSchema>;

/** `ui.feedback.resolve`: the person says a comment is dealt with. */
export const UiFeedbackResolveParamsSchema = z.strictObject({
  viewId: UiViewIdSchema,
  feedbackId: UiFeedbackIdSchema,
});
export type UiFeedbackResolveParams = z.infer<typeof UiFeedbackResolveParamsSchema>;

/** What add and resolve answer: the comment after the change, and its view. */
export const UiFeedbackResultSchema = z.object({
  feedback: UiViewFeedbackItemSchema,
  view: UiViewSummarySchema,
  asOf: z.string(),
});
export type UiFeedbackResult = z.infer<typeof UiFeedbackResultSchema>;
