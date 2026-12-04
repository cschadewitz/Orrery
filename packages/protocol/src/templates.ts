/** Authorized local template authoring; source Save and generation Apply are separate commands. */
import { z } from "zod";
import { ConfigApplyResultSchema } from "./config.js";
const identity = z.strictObject({ workspaceId: z.string().min(1), instanceId: z.string().min(1) });
const revision = z.string();
const text = z.string().max(262_144);
export const TemplateDiagnosticSchema = z.object({
  key: z.string().optional(),
  code: z.enum(["duplicate-id", "missing-id", "front-matter", "reference", "compatibility", "invalid"]),
  message: z.string(),
});
export const TemplateCatalogSchema = z.object({
  target: identity,
  catalogRevision: revision,
  /** Config and workflow source fence, independent of instruction-source saves. */
  contextRevision: revision,
  configRevision: revision,
  generation: z.string().min(1),
  assets: z.array(
    z.object({
      key: z.string(),
      id: z.string(),
      revision,
      version: z.string(),
      requires: z.array(z.string()),
      partials: z.array(z.string()),
      usedBy: z.array(z.string()),
      source: z.discriminatedUnion("state", [
        z.object({ state: z.literal("available"), text }),
        z.object({ state: z.literal("withheld") }),
      ]),
    }),
  ),
  assignments: z.array(
    z.object({
      key: z.string(),
      workflowId: z.string(),
      nodeId: z.string(),
      revision,
      templateId: z.string().optional(),
    }),
  ),
  workflows: z.array(z.object({ id: z.string(), version: z.string() })),
  errors: z.array(TemplateDiagnosticSchema),
  /**
   * Protocol 2.33 (#1379): where `templates.create` saves a new template. `folder` is relative
   * to the configuration directory and `/`-separated; `covered` says a configured `templates`
   * pattern registers a new file directly in it, and `pattern` is the one to add when none does.
   * A nested id (`review/security`) is checked exactly by `templates.create`. Absent,
   * with `createRefused` saying why, when new templates cannot be created here.
   */
  createTarget: z.object({ folder: z.string(), covered: z.boolean(), pattern: z.string().optional() }).optional(),
  createRefused: z.string().optional(),
});
export const TemplateReadParamsSchema = z.strictObject({});
export const TemplateCandidateSchema = z.strictObject({
  target: identity,
  key: z.string().min(1),
  expectedSourceRevision: revision,
  expectedCatalogRevision: revision,
  expectedConfigGeneration: z.string().min(1),
  draftSequence: z.number().int().nonnegative(),
  text,
});
export const TemplateReviewSchema = z.object({
  candidateRevision: z.string().min(1),
  errors: z.array(TemplateDiagnosticSchema),
  compatibility: z.enum(["compatible", "incompatible", "unavailable"]),
  changes: z.array(z.string()),
});
export const TemplatePreviewParamsSchema = z.strictObject({
  candidate: TemplateCandidateSchema.optional(),
  target: identity,
  expectedCatalogRevision: revision,
  expectedConfigGeneration: z.string().min(1),
  id: z.string().min(1),
  pack: z
    .string()
    .regex(/^[A-Za-z0-9_-]+$/)
    .optional(),
  fixtures: z.strictObject({ values: z.record(z.string(), z.unknown()), artifacts: z.record(z.string(), z.string()) }),
});
export const TemplatePreviewSchema = z.object({
  requestedId: z.string(),
  resolvedId: z.string(),
  fallback: z.boolean(),
  partialIds: z.array(z.string()),
  text,
});
export const TemplateSaveParamsSchema = z.strictObject({
  candidate: TemplateCandidateSchema,
  candidateRevision: z.string().min(1),
});
export const TemplateSaveResultSchema = z.object({
  status: z.literal("saved"),
  candidateRevision: z.string(),
  snapshot: TemplateCatalogSchema,
});
export const TemplateVariantParamsSchema = z.strictObject({
  target: identity,
  key: z.string(),
  expectedSourceRevision: revision,
  expectedCatalogRevision: revision,
  expectedConfigGeneration: z.string(),
  pack: z.string().regex(/^[A-Za-z0-9_-]+$/),
});
export const TemplateVariantResultSchema = z.object({ key: z.string(), text });
/** A new template's id (#1379): nested names, no pack override, at most 128 characters. */
export const TEMPLATE_CREATE_ID = /^[A-Za-z0-9][A-Za-z0-9_-]*(?:\/[A-Za-z0-9][A-Za-z0-9_-]*)*$/;
export const TemplateCreateParamsSchema = z.strictObject({
  target: identity,
  expectedCatalogRevision: revision,
  expectedConfigGeneration: z.string().min(1),
  id: z.string().max(128).regex(TEMPLATE_CREATE_ID),
  name: z.string().trim().min(1).max(256),
  /** Copy the body and metadata of a catalog source; absent is a skeleton. */
  from: z.strictObject({ key: z.string().min(1), expectedSourceRevision: revision }).optional(),
});
/**
 * The pending source a `templates.save` with `expectedSourceRevision` of the empty digest
 * creates. `path` is where, relative to the configuration directory and `/`-separated.
 */
export const TemplateCreateResultSchema = z.object({ key: z.string(), path: z.string(), text });
/**
 * Protocol 2.37 (#1378): delete a saved prompt template's file. `validateOnly` reviews it: the
 * path, and every step and template that uses it. A delete that would leave a use dangling is
 * refused with those uses named; nothing updates them for the caller. Like a save, the deletion
 * takes effect for launches once the catalog is applied (`templates.publish`).
 */
export const TemplateDeleteParamsSchema = z.strictObject({
  target: identity,
  expectedCatalogRevision: revision,
  expectedConfigGeneration: z.string().min(1),
  key: z.string().min(1),
  expectedSourceRevision: revision,
  validateOnly: z.boolean().optional(),
});
export const TemplateDeleteResultSchema = z.object({
  written: z.boolean(),
  /** Relative to the configuration directory, `/`-separated. */
  path: z.string(),
  /** `workflow:step` and `template:id` uses; a delete is refused while any remain. */
  usedBy: z.array(z.string()),
  /**
   * Configured workflows and other templates that could not be parsed, so could not be checked
   * for uses. An empty `usedBy` means unused only when this is empty too; a delete is refused
   * otherwise.
   */
  unchecked: z.array(z.string()),
  snapshot: TemplateCatalogSchema,
});
/**
 * Protocol 2.41 (#1606): rename a saved prompt template's id, updating everything that names it
 * in the same reviewed change: each workflow step and decision-agent source that selects it
 * (that workflow is published at its next version), every `{{> id}}` partial include of it in
 * other templates and in workflow text, and its own front matter. `validateOnly` is the review
 * and returns the `reviewToken` the rename must name. The rename activates one configuration
 * generation and puts every file back if activation refuses it.
 */
export const TemplateRenameParamsSchema = z
  .strictObject({
    target: identity,
    expectedCatalogRevision: revision,
    expectedConfigGeneration: z.string().min(1),
    key: z.string().min(1),
    expectedSourceRevision: revision,
    newId: z.string().max(128).regex(TEMPLATE_CREATE_ID),
    reviewToken: z
      .string()
      .regex(/^[0-9a-f]{64}$/)
      .optional(),
    validateOnly: z.boolean().optional(),
  })
  .refine((p) => p.validateOnly === true || p.reviewToken !== undefined, {
    message: "reviewToken is required to rename",
    path: ["reviewToken"],
  });
export const TemplateRenameResultSchema = z.object({
  renamed: z.boolean(),
  id: z.string(),
  newId: z.string(),
  /**
   * The file now, and where the renamed template is saved: `<newId>.md` in the same templates
   * folder when the file is named for its id, that folder exists and a configured pattern takes
   * it, else the same file. Both relative to the configuration directory, `/`-separated.
   */
  path: z.string(),
  newPath: z.string(),
  /**
   * What the rename rewrites: `workflow:step` for a step or decision-agent source that selects
   * it, `template:id` for a template that includes it, `text:workflow:step` for a partial include
   * of it in a workflow's own text (an inline prompt, a question). Uses of `usedBy`'s shapes.
   */
  updates: z.array(z.string()),
  /** As a delete's: configured workflows and templates that do not parse. A rename is refused while any remain. */
  unchecked: z.array(z.string()),
  /**
   * Workflows with an unpublished draft that names this template, or that could not be read to
   * check. The rename does not rewrite drafts; reconcile them after it.
   */
  drafts: z.array(z.string()),
  /** Binds the rename to this review: the catalog, the generation and every finding above. */
  reviewToken: z.string(),
  apply: ConfigApplyResultSchema.optional(),
  snapshot: TemplateCatalogSchema,
});
export const TemplatePublicationParamsSchema = z.strictObject({
  target: identity,
  expectedCatalogRevision: revision,
  expectedConfigRevision: revision,
  expectedConfigGeneration: z.string().min(1),
  validateOnly: z.boolean().optional(),
});
export const TemplateAssignmentParamsSchema = z.strictObject({
  target: identity,
  expectedCatalogRevision: revision,
  expectedConfigGeneration: z.string(),
  key: z.string(),
  expectedSourceRevision: revision,
  templateId: z.string().min(1),
  version: z.string().min(1),
  validateOnly: z.boolean().optional(),
  candidateRevision: z.string().optional(),
});
export const TemplateAssignmentResultSchema = z.object({
  written: z.boolean(),
  candidateRevision: z.string(),
  snapshot: TemplateCatalogSchema,
});
export const TemplateHistoryParamsSchema = z.strictObject({ target: identity, key: z.string().min(1) });
export const TemplateHistoryResultSchema = z.object({
  entries: z.array(
    z.object({ revision: z.string().regex(/^[a-f0-9]{64}$/), at: z.iso.datetime(), generation: z.uuid().optional() }),
  ),
  /** Digest-only acknowledged source saves and activations; does not provide old source lookup. */
  scope: z.literal("acknowledged-local-revisions"),
});
export const TEMPLATE_METHOD_CONTRACTS = {
  "templates.get": { params: TemplateReadParamsSchema, result: TemplateCatalogSchema },
  "templates.validate": { params: TemplateCandidateSchema, result: TemplateReviewSchema },
  "templates.preview": { params: TemplatePreviewParamsSchema, result: TemplatePreviewSchema },
  "templates.variant": { params: TemplateVariantParamsSchema, result: TemplateVariantResultSchema },
  /** Protocol 2.33 (#1379): a new template, saved by `templates.save` like a pack variant. */
  "templates.create": { params: TemplateCreateParamsSchema, result: TemplateCreateResultSchema },
  "templates.save": { params: TemplateSaveParamsSchema, result: TemplateSaveResultSchema },
  "templates.assign": { params: TemplateAssignmentParamsSchema, result: TemplateAssignmentResultSchema },
  "templates.publish": { params: TemplatePublicationParamsSchema, result: ConfigApplyResultSchema },
  "templates.history": { params: TemplateHistoryParamsSchema, result: TemplateHistoryResultSchema },
  /** Protocol 2.37 (#1378): delete a template nothing uses. */
  "templates.delete": { params: TemplateDeleteParamsSchema, result: TemplateDeleteResultSchema },
  /** Protocol 2.41 (#1606): rename a template and every use of it. */
  "templates.rename": { params: TemplateRenameParamsSchema, result: TemplateRenameResultSchema },
} as const;
export type TemplateCatalog = z.infer<typeof TemplateCatalogSchema>;
export type TemplateSourceCandidate = z.infer<typeof TemplateCandidateSchema>;
export type TemplateSourceReview = z.infer<typeof TemplateReviewSchema>;
export type TemplatePreviewParams = z.infer<typeof TemplatePreviewParamsSchema>;
export type TemplateVariantParams = z.infer<typeof TemplateVariantParamsSchema>;
export type TemplateCreateParams = z.infer<typeof TemplateCreateParamsSchema>;
export type TemplateCreateResult = z.infer<typeof TemplateCreateResultSchema>;
export type TemplateDeleteParams = z.infer<typeof TemplateDeleteParamsSchema>;
export type TemplateDeleteResult = z.infer<typeof TemplateDeleteResultSchema>;
export type TemplateRenameParams = z.infer<typeof TemplateRenameParamsSchema>;
export type TemplateRenameResult = z.infer<typeof TemplateRenameResultSchema>;
export type TemplatePublicationParams = z.infer<typeof TemplatePublicationParamsSchema>;
export type TemplateAssignmentParams = z.infer<typeof TemplateAssignmentParamsSchema>;
