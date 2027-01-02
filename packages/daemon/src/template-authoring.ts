/** File-backed template authoring over the config writer lock; never reads protected run material. */
import { randomUUID } from "node:crypto";
import { link, lstat, open, readdir, readFile, realpath, rename, unlink } from "node:fs/promises";
import { isDeepStrictEqual } from "node:util";
import { basename, dirname, extname, isAbsolute, join, matchesGlob, posix, relative, resolve, sep } from "node:path";
import { isMap, isScalar, isSeq, parseDocument } from "yaml";
import {
  expandPatterns,
  OrreryError,
  parseFrontMatter,
  parseOrreryConfig,
  parsePromptTemplate,
  parseWorkflow,
  releaseAssets,
  hasReleasePlaceholder,
  withoutReleasePlaceholders,
  renamePartial,
  renderTemplate,
  TEMPLATE_AUTHORING_BOUNDS,
  sha256,
  pathInPlace,
  redactCredentials,
  templateReferences,
  TemplateRegistry,
  validateWorkflow,
  type OrreryConfig,
  type PromptTemplate,
  type WorkflowDefinition,
  type WorkflowGraph,
  type SubworkflowRef,
} from "@orrery/core";
import {
  ProtocolFault,
  TemplateHistoryResultSchema,
  type ConfigApplyResult,
  type ConfigGetResult,
  type TemplateCatalog,
  type TemplateSourceCandidate,
  type TemplateSourceReview,
  type TemplatePreviewParams,
  type TemplateVariantParams,
  type TemplateCreateParams,
  type TemplateCreateResult,
  type TemplateDeleteParams,
  type TemplateDeleteResult,
  type TemplateRenameParams,
  type TemplateRenameResult,
  type TemplatePublicationParams,
} from "@orrery/protocol";
import { syncFolderOf } from "@orrery/agents";
import { coveredBy, nextWorkflowVersion, templateCreateTarget } from "./workflow-drafts.js";

type Diagnostic = TemplateSourceReview["errors"][number];
type Source = {
  key: string;
  path: string;
  text: string;
  revision: string;
  template?: PromptTemplate;
  /** It declares nothing in front matter, as a README does not: it is no template, and nothing is wrong with it. */
  plain?: true;
};
type WorkflowSource = { key: string; path: string; text: string; revision: string; workflow: WorkflowDefinition };
type Loaded = {
  view: ConfigGetResult;
  sources: Source[];
  workflows: WorkflowSource[];
  /** Configured workflows that could not be parsed, so their template references are unknown. */
  unparsedWorkflows: string[];
  snapshot: TemplateCatalog;
};
export interface TemplateAuthoringOptions {
  baseDir: string;
  readConfig(): Promise<ConfigGetResult>;
  exclusive<T>(command: () => Promise<T>): Promise<T>;
  applyLocked(
    params: { expectedRevision: string; expectedGeneration: string; validateOnly: boolean },
    recheck: () => Promise<void>,
  ): Promise<ConfigApplyResult>;
  changed(): Promise<void>;
}
function refuse(message: string): never {
  throw new ProtocolFault("CONFIG_STALE", message);
}
function invalid(message: string): never {
  throw new OrreryError("CONFIG_INVALID", message);
}
const assetKey = (path: string) => sha256(resolve(path));
const EMPTY = sha256("");
/** The most bytes of one workflow draft file read to check it for uses (a draft's own bound). */
const MAX_DRAFT_BYTES = 8 * 1024 * 1024;
const RENAME_STALE = "The prompt templates changed since this review. Review the rename again.";

/** Canonical graph paths include inline graphs and decision-agent instruction choices. */
function selections(
  graph: WorkflowGraph,
  prefix: (string | number)[] = ["nodes"],
): { path: (string | number)[]; nodeId: string; templateId?: string }[] {
  return Object.entries(graph.nodes).flatMap(([id, node]) => {
    const path = [...prefix, id];
    const nodeId = path.filter((part) => part !== "nodes" && part !== "graph").join("::");
    if (node.type === "agent") return [{ path, nodeId, ...(node.template ? { templateId: node.template } : {}) }];
    if (node.type === "decision" && node.source.kind === "agent")
      return [
        { path: [...path, "source"], nodeId, ...(node.source.template ? { templateId: node.source.template } : {}) },
      ];
    const nested = (ref: SubworkflowRef | undefined, suffix: string[]) =>
      ref && "graph" in ref ? selections(ref.graph, [...path, ...suffix, "graph", "nodes"]) : [];
    if (node.type === "loop") return nested(node.body, ["body"]);
    if (node.type === "parallel")
      return [
        ...Object.entries(node.branches ?? {}).flatMap(([key, ref]) => nested(ref, ["branches", key])),
        ...nested(node.forEach?.body, ["forEach", "body"]),
      ];
    return [];
  });
}

/** Reads the source's template. Diagnostics are fixed prose: parser exceptions may contain arbitrary rejected source. */
function parseSource(source: Source, edited: boolean): Omit<Diagnostic, "key"> | undefined {
  delete source.template;
  delete source.plain;
  try {
    if (!edited && !Object.keys(parseFrontMatter(source.text).data).length) {
      source.plain = true;
      return undefined;
    }
    const template = parsePromptTemplate(source.text);
    if (!template.id.trim()) return { code: "missing-id", message: "Declare a non-empty template ID in front matter." };
    templateReferences(template.body);
    source.template = template;
    return undefined;
  } catch {
    return {
      code: "front-matter",
      message: "Declare a valid ID and front matter; check template directives and expressions.",
    };
  }
}
/**
 * What is wrong with the templates and the workflows' use of them. Each message names its file. The
 * source at `edited` must be a template; any other without front matter is left alone (#2685).
 */
function catalogDiagnostics(
  sources: Source[],
  workflows: WorkflowSource[],
  display: (path: string) => string,
  edited?: string,
): Diagnostic[] {
  const errors: Diagnostic[] = [];
  const report = (source: Source, code: Diagnostic["code"], message: string) =>
    errors.push({ key: source.key, code, message: `${display(source.path)}: ${message}` });
  for (const source of sources) {
    const wrong = parseSource(source, source.key === edited);
    if (wrong) report(source, wrong.code, wrong.message);
  }
  const byId = new Map<string, Source>();
  for (const source of sources) {
    const template = source.template;
    if (!template) continue;
    if (byId.has(template.id))
      report(source, "duplicate-id", "Template ID is already declared. Change one ID and its consumers.");
    byId.set(template.id, source);
  }
  const visiting = new Set<string>(),
    visited = new Set<string>();
  function visit(source: Source): void {
    const template = source.template;
    if (!template || visited.has(template.id)) return;
    if (visiting.has(template.id)) {
      report(source, "reference", "Partial references form a cycle. Remove the recursive exact-ID reference.");
      return;
    }
    visiting.add(template.id);
    for (const id of templateReferences(template.body)) {
      const partial = byId.get(id);
      if (!partial)
        report(
          source,
          "reference",
          "An exact-ID partial is missing. Register that ID; partials do not use pack fallback.",
        );
      else visit(partial);
    }
    visiting.delete(template.id);
    visited.add(template.id);
  }
  for (const source of sources) visit(source);
  for (const source of sources) {
    const template = source.template;
    if (!template?.id.includes("/")) continue;
    const base = byId.get(template.id.slice(template.id.indexOf("/") + 1))?.template;
    if (
      base &&
      (template.requires.some((kind) => !base.requires.includes(kind)) || template.produces !== base.produces)
    )
      report(
        source,
        "compatibility",
        "Pack override requires additional context or changes the produced artifact kind. Keep the base instruction contract.",
      );
  }
  for (const { path, workflow } of workflows) {
    const check = validateWorkflow(workflow, { hasTemplate: (id) => byId.has(id) });
    if (!check.ok)
      errors.push({
        code: "reference",
        message: `${display(path)}: A configured workflow is invalid or references a missing template. Repair its instruction selection.`,
      });
  }
  return errors;
}

/**
 * The keys of every source that `source` depends on: itself, the templates it includes, theirs in
 * turn, and any that declares the same ID as one of them.
 */
function dependencies(source: Source, sources: Source[]): Set<string> {
  const found = new Set<Source>([source]);
  // A set is walked with what is added to it on the way.
  for (const { template } of found) {
    if (!template) continue;
    const ids = [template.id, ...templateReferences(template.body)];
    for (const other of sources) if (other.template && ids.includes(other.template.id)) found.add(other);
  }
  return new Set([...found].map(({ key }) => key));
}

/**
 * `errors` without those that were there `before` (#2685): another file that was already broken
 * does not stop an edit. Those of `own`, which the edited template depends on, always stay.
 */
function withoutStanding(errors: Diagnostic[], before: Diagnostic[], own: Set<string>): Diagnostic[] {
  const name = ({ key, code, message }: Diagnostic) => JSON.stringify([key, code, message]);
  const standing = new Map<string, number>();
  for (const error of before) standing.set(name(error), (standing.get(name(error)) ?? 0) + 1);
  return errors.filter((error) => {
    const left = standing.get(name(error)) ?? 0;
    if (!left || (error.key !== undefined && own.has(error.key))) return true;
    standing.set(name(error), left - 1);
    return false;
  });
}

export class TemplateAuthoringService {
  /** Pending sources, keyed by their future file identity: pack variants and new templates (#1379). */
  private variants = new Map<
    string,
    { path: string; origin?: string; originRevision?: string; id: string; catalog: string; generation: string }
  >();
  constructor(private readonly options: TemplateAuthoringOptions) {}
  private assertTarget(target: TemplateSourceCandidate["target"], current: TemplateSourceCandidate["target"]): void {
    if (target.workspaceId !== current.workspaceId || target.instanceId !== current.instanceId)
      refuse("Template target changed.");
  }
  private fence(
    loaded: Loaded,
    params: {
      target: TemplateSourceCandidate["target"];
      expectedCatalogRevision: string;
      expectedConfigGeneration: string;
    },
  ): void {
    this.assertTarget(params.target, loaded.snapshot.target);
    if (
      params.expectedCatalogRevision !== loaded.snapshot.catalogRevision ||
      params.expectedConfigGeneration !== loaded.snapshot.generation
    )
      refuse("Template catalog or active generation changed. Reconcile retained source and review again.");
  }
  private async text(path: string): Promise<string> {
    const stat = await lstat(path);
    if (!stat.isFile() || stat.isSymbolicLink() || stat.size > 262_144 || (await realpath(path)) !== resolve(path))
      invalid("Configured asset must be a bounded regular file without symlink traversal.");
    return readFile(path, "utf8");
  }
  /**
   * The catalog as configured. `read` (only `templates.get`, #1235) also reads a managed server's
   * shipped assets: `${ORRERY_RELEASE}` resolved exactly as the daemon resolved it when it loaded
   * them (`releaseAssets`). Any other `${…}`, and every command that writes, still refuses.
   */
  private async loaded(target: TemplateSourceCandidate["target"], mode: "read" | "write" = "write"): Promise<Loaded> {
    const view = await this.options.readConfig();
    if (!view.generation) throw new OrreryError("NOT_SUPPORTED", "Template authoring needs configuration generations.");
    let config: Pick<OrreryConfig, "templates" | "workflows"> = parseOrreryConfig(view.config.parsed);
    const patterns = [...config.templates, ...config.workflows];
    const unresolved = (pattern: string) =>
      (mode === "read" ? withoutReleasePlaceholders(pattern) : pattern).includes("${");
    if (patterns.some(unresolved))
      throw new OrreryError("NOT_SUPPORTED", "Managed release assets require concrete configured paths.");
    if (mode === "read" && patterns.some(hasReleasePlaceholder))
      config = await releaseAssets(config).catch(() => {
        throw new OrreryError("NOT_SUPPORTED", "Managed release assets require a concrete managed release.");
      });
    const sources: Source[] = [],
      workflows: WorkflowSource[] = [];
    const workflowDigests = new Map<string, string>();
    const paths = await expandPatterns(config.templates, this.options.baseDir);
    const workflowPaths = await expandPatterns(config.workflows, this.options.baseDir);
    if (paths.length + workflowPaths.length > 500) invalid("Asset catalog exceeds the authoring bound.");
    for (const path of paths) {
      const text = await this.text(path);
      sources.push({ key: assetKey(path), path, text, revision: sha256(text) });
    }
    const errors: Diagnostic[] = [];
    const unparsedWorkflows: string[] = [];
    for (const path of workflowPaths) {
      const text = await this.text(path);
      workflowDigests.set(path, sha256(text));
      try {
        workflows.push({
          key: assetKey(path),
          path,
          text,
          revision: sha256(text),
          workflow: parseWorkflow(text, path),
        });
      } catch {
        unparsedWorkflows.push(path);
        errors.push({
          code: "invalid",
          message: `${this.display(path)}: A configured workflow cannot be parsed. Repair its source before template publication.`,
        });
      }
    }
    errors.push(...catalogDiagnostics(sources, workflows, (path) => this.display(path)));
    const assignments = workflows.flatMap((source) =>
      selections(source.workflow).map((selection) => ({
        key: `${source.key}:${JSON.stringify(selection.path)}`,
        workflowId: source.workflow.id,
        nodeId: selection.nodeId,
        revision: source.revision,
        ...(selection.templateId ? { templateId: selection.templateId } : {}),
      })),
    );
    const partialUses = new Map<string, string[]>();
    for (const source of sources) {
      if (!source.template) continue;
      for (const id of templateReferences(source.template.body)) {
        const uses = partialUses.get(id) ?? [];
        uses.push(`template:${source.template.id}`);
        partialUses.set(id, uses);
      }
    }
    const snapshot: TemplateCatalog = {
      target,
      configRevision: view.config.revision,
      generation: view.generation.activeGeneration,
      contextRevision: sha256(
        JSON.stringify([
          view.config.revision,
          workflowPaths.map((path) => [assetKey(path), workflowDigests.get(path)]),
        ]),
      ),
      catalogRevision: sha256(
        JSON.stringify([
          view.config.revision,
          sources.map(({ key, revision }) => [key, revision]),
          workflowPaths.map((path) => [assetKey(path), workflowDigests.get(path)]),
        ]),
      ),
      // A file that is no template is not offered as one.
      assets: sources
        .filter((source) => !source.plain)
        .map((source) => ({
          key: source.key,
          revision: source.revision,
          id: source.template?.id ?? "",
          version: source.template?.version ?? "",
          requires: source.template?.requires ?? [],
          partials: source.template ? templateReferences(source.template.body) : [],
          usedBy: assignments
            .filter(
              (assignment) => assignment.templateId !== undefined && assignment.templateId === source.template?.id,
            )
            .map((assignment) => `${assignment.workflowId}:${assignment.nodeId}`)
            .concat(partialUses.get(source.template?.id ?? "") ?? []),
          source: { state: "available", text: source.text },
        })),
      assignments,
      workflows: workflows.map(({ workflow }) => ({ id: workflow.id, version: workflow.version })),
      errors,
    };
    // Where a new template goes (#1379). `covered` is for one directly in the folder; a nested
    // id is checked exactly at create, which names the pattern to add.
    const where = templateCreateTarget(config.templates, this.options.baseDir);
    if ("reason" in where) snapshot.createRefused = where.reason;
    else
      snapshot.createTarget = coveredBy(
        config.templates,
        posix.join(where.folder, "new-template.md"),
        this.options.baseDir,
      )
        ? { folder: where.folder, covered: true }
        : { folder: where.folder, covered: false, pattern: `${where.folder === "." ? "" : `${where.folder}/`}**/*.md` };
    return { view, sources, workflows, unparsedWorkflows, snapshot };
  }
  /**
   * What uses the template at `key`, and which configured sources could not be read for uses
   * (#1378): a workflow that does not parse, or another template whose source does not parse.
   * An empty `usedBy` proves nothing while `unchecked` is not empty.
   */
  private uses(loaded: Loaded, key: string): { usedBy: string[]; unchecked: string[] } {
    return {
      usedBy: loaded.snapshot.assets.find((asset) => asset.key === key)?.usedBy ?? [],
      unchecked: [
        ...loaded.unparsedWorkflows,
        ...loaded.sources.filter((item) => item.key !== key && !item.template && !item.plain).map((item) => item.path),
      ].map((path) => this.display(path)),
    };
  }
  async read(target: TemplateSourceCandidate["target"], authorize: () => Promise<void>): Promise<TemplateCatalog> {
    await authorize();
    const loaded = await this.loaded(target, "read");
    await authorize();
    return loaded.snapshot;
  }
  private candidate(
    loaded: Loaded,
    candidate: TemplateSourceCandidate,
  ): { sources: Source[]; source: Source; errors: Diagnostic[]; review: TemplateSourceReview } {
    this.fence(loaded, candidate);
    const existing = loaded.sources.find((source) => source.key === candidate.key);
    const variant = this.variants.get(candidate.key);
    if (
      !existing &&
      (!variant ||
        variant.catalog !== loaded.snapshot.catalogRevision ||
        variant.generation !== loaded.snapshot.generation ||
        (variant.origin !== undefined &&
          !loaded.sources.some(
            (source) => source.key === variant.origin && source.revision === variant.originRevision,
          )))
    )
      refuse(
        variant?.origin === undefined
          ? "The new prompt template is no longer current. Create it again from the current catalog."
          : "Source identity is unavailable. Recreate the variant from current source.",
      );
    if (candidate.expectedSourceRevision !== (existing?.revision ?? EMPTY))
      refuse("Prompt template changed since it was read.");
    const source: Source = {
      key: candidate.key,
      path: existing?.path ?? variant!.path,
      text: candidate.text,
      revision: sha256(candidate.text),
    };
    const byPath = (a: Source, b: Source) => a.path.localeCompare(b.path);
    const display = (path: string) => this.display(path);
    const sources = [...loaded.sources.filter((entry) => entry.key !== candidate.key), source].sort(byPath);
    const all = catalogDiagnostics(sources, loaded.workflows, display, candidate.key);
    const saved = loaded.sources.map((entry) => ({ ...entry })).sort(byPath);
    const before = catalogDiagnostics(saved, loaded.workflows, display);
    // A workflow that is broken already may also use the ID that this edit takes away.
    const renamed = existing?.template !== undefined && existing.template.id !== source.template?.id;
    const standing = renamed ? before.filter((error) => error.key !== undefined) : before;
    const errors = [
      // What a workflow that does not parse uses is unknown, so it stops every edit.
      ...loaded.snapshot.errors.filter((error) => !error.key && error.code !== "reference"),
      ...withoutStanding(all, standing, dependencies(source, sources)),
    ];
    if (!existing && source.template?.id !== variant!.id)
      errors.push({
        key: candidate.key,
        code: "invalid",
        message:
          variant!.origin === undefined
            ? `Keep the template ID ${variant!.id} this template was created with, or create it again under another ID.`
            : "Keep the service-derived variant ID or recreate this variant.",
      });
    const from = existing?.template,
      to = source.template;
    const changes = [
      existing
        ? "One existing source will be saved."
        : variant!.origin === undefined
          ? `One new prompt template will be created at ${this.display(source.path)}.`
          : "One pack variant source will be created.",
    ];
    if (from?.body !== to?.body) changes.push("Prompt template body changed; values are withheld from this review.");
    if (from?.version !== to?.version)
      changes.push("Version metadata changed; the label is not immutable lookup identity.");
    if (JSON.stringify(from?.requires) !== JSON.stringify(to?.requires))
      changes.push("Declared context requirements changed.");
    if (JSON.stringify(from?.meta) !== JSON.stringify(to?.meta) || from?.produces !== to?.produces)
      changes.push("Metadata or produced-artifact declaration changed; values are withheld.");
    const review: TemplateSourceReview = {
      candidateRevision: sha256(JSON.stringify([loaded.snapshot.catalogRevision, candidate.key, source.revision])),
      errors,
      compatibility: errors.length ? "incompatible" : "compatible",
      changes,
    };
    return { sources, source, errors: all, review };
  }
  async validate(candidate: TemplateSourceCandidate, authorize: () => Promise<void>): Promise<TemplateSourceReview> {
    await authorize();
    const loaded = await this.loaded(candidate.target);
    const result = this.candidate(loaded, candidate).review;
    await authorize();
    this.fence(await this.loaded(candidate.target), candidate);
    return result;
  }
  async preview(params: TemplatePreviewParams, authorize: () => Promise<void>) {
    await authorize();
    const loaded = await this.loaded(params.target);
    this.fence(loaded, params);
    const candidate = params.candidate ? this.candidate(loaded, params.candidate) : undefined;
    const sources = candidate?.sources ?? loaded.sources;
    const catalogErrors = candidate?.errors ?? loaded.snapshot.errors;
    const unresolved = (error: Diagnostic): never =>
      invalid(`Resolve template validation errors before preview: ${error.message}`);
    if (candidate?.review.errors[0]) unresolved(candidate.review.errors[0]);
    const registry = new TemplateRegistry();
    for (const source of sources) if (source.template) registry.register(source.template);
    let template: PromptTemplate;
    try {
      template = registry.get(params.id, params.pack ? { pack: params.pack } : {});
    } catch {
      // It may be in a source that could not be read.
      if (catalogErrors[0]) unresolved(catalogErrors[0]);
      invalid("Choose a registered template ID before preview.");
    }
    // Only what the previewed template depends on has to be right (#2685).
    const own = dependencies(
      sources.find((source) => source.template === template)!,
      sources,
    );
    const wrong = catalogErrors.find((error) => error.key !== undefined && own.has(error.key));
    if (wrong) unresolved(wrong);
    const partialIds: string[] = [];
    const fixtures = params.fixtures;
    if (JSON.stringify(fixtures).length > 262_144) invalid("Preview fixtures exceed the authoring bound.");
    // values cannot replace artifact fixtures; there is no environment, path, secret or agent resolver here.
    let text: string;
    try {
      text = renderTemplate(
        template.body,
        {
          ...fixtures.values,
          artifacts: Object.fromEntries(Object.entries(fixtures.artifacts).map(([id, content]) => [id, { content }])),
        },
        {
          partials: (id) => {
            if (!partialIds.includes(id)) partialIds.push(id);
            return registry.partials(id);
          },
          ...TEMPLATE_AUTHORING_BOUNDS,
        },
      );
    } catch (error) {
      // The renderer's own reason (#1380): an expression it cannot read, a missing partial, a
      // bound it hit. It names template text and paths, never fixture values, and is redacted as the
      // rendered text is.
      const reason =
        error instanceof OrreryError
          ? redactPreview(error.message.slice(0, 500), loaded.view.config.parsed)
          : "the template could not be rendered";
      invalid(`Preview could not render: ${reason}`);
    }
    if (text.length > 262_144) invalid("Rendered prompt exceeds the preview bound.");
    await authorize();
    this.fence(await this.loaded(params.target), params);
    return {
      requestedId: params.id,
      resolvedId: template.id,
      fallback: params.pack !== undefined && template.id === params.id,
      partialIds,
      text: redactPreview(text, loaded.view.config.parsed),
    };
  }
  private async writable(path: string): Promise<void> {
    const base = await realpath(this.options.baseDir),
      parent = await realpath(dirname(path));
    const rel = relative(base, parent);
    if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel))
      invalid("Save requires an asset inside this configuration directory. Import a local copy first.");
    if (parent !== resolve(dirname(path))) invalid("Asset directory traverses a symlink.");
  }
  async variant(params: TemplateVariantParams, authorize: () => Promise<void>) {
    await authorize();
    const loaded = await this.loaded(params.target);
    this.fence(loaded, params);
    const source = loaded.sources.find((item) => item.key === params.key);
    if (!source?.template || source.revision !== params.expectedSourceRevision) refuse("Variant origin changed.");
    const id = `${params.pack}/${source.template.id}`;
    if (loaded.sources.some((item) => item.template?.id === id)) invalid("Pack variant already exists.");
    const path = join(dirname(source.path), `${params.pack}.${basename(source.path)}`);
    await this.writable(path);
    if (
      await lstat(path).catch((error: unknown) => {
        if ((error as { code?: string }).code !== "ENOENT") throw error;
        return undefined;
      })
    )
      invalid("Variant source filename is already in use. Choose another pack name.");
    const config = parseOrreryConfig(loaded.view.config.parsed);
    if (!config.templates.some((pattern) => matchesGlob(path, resolve(this.options.baseDir, pattern))))
      invalid("Configured template patterns do not admit a sibling variant. Extend the pattern in Config first.");
    const match = /^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/.exec(source.text);
    if (!match) invalid("Variant origin needs YAML front matter.");
    const document = parseDocument(match[1]!);
    const idNode = document.get("id", true);
    if (document.errors.length || !isScalar(idNode) || typeof idNode.value !== "string" || !idNode.range)
      invalid("Variant ID needs a scalar source span.");
    const start = source.text.indexOf(match[1]!);
    const text =
      source.text.slice(0, start + idNode.range[0]) + JSON.stringify(id) + source.text.slice(start + idNode.range[1]);
    parsePromptTemplate(text);
    await authorize();
    this.fence(await this.loaded(params.target), params);
    if (this.variants.size >= 500) this.variants.delete(this.variants.keys().next().value!);
    // The stable key is the service's future configured file identity, never a renderer path.
    const key = assetKey(path);
    this.variants.set(key, {
      path,
      origin: source.key,
      originRevision: source.revision,
      id,
      catalog: loaded.snapshot.catalogRevision,
      generation: loaded.snapshot.generation,
    });
    return { key, text };
  }
  /** A path relative to the configuration directory, `/`-separated, for messages. */
  private display(path: string): string {
    return relative(resolve(this.options.baseDir), path).split(sep).join("/");
  }
  /**
   * A new template's folder (#1379) must already exist: a real directory inside the
   * configuration directory by path component, reached without a symlink. Nothing here makes
   * a folder; creating one waits for a directory primitive anchored to a verified identity.
   */
  private async existingFolder(path: string): Promise<void> {
    const root = resolve(this.options.baseDir);
    const rel = relative(root, path);
    if (rel === "" || rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel))
      invalid("A new template must be saved inside the configuration directory.");
    const folder = dirname(path);
    const stat = await lstat(folder).catch((error: unknown) => {
      if (!["ENOENT", "ENOTDIR"].includes((error as { code?: string }).code ?? "")) throw error;
      return undefined;
    });
    if (stat?.isSymbolicLink())
      invalid(`The folder ${this.display(folder)}/ is a symlink. Choose an id in a real folder of the workspace.`);
    if (stat && !stat.isDirectory()) invalid(`${this.display(folder)} is a file, not a folder.`);
    if (!stat)
      invalid(
        `The folder ${this.display(folder)}/ does not exist. Create it in the workspace first, or choose an id that does not need it.`,
      );
    await this.writable(path);
  }
  /**
   * A new prompt template (#1379): derive its source and hold it pending, like a pack variant,
   * until `save` creates the file exclusively. Writes nothing.
   */
  async create(params: TemplateCreateParams, authorize: () => Promise<void>): Promise<TemplateCreateResult> {
    await authorize();
    const loaded = await this.loaded(params.target);
    this.fence(loaded, params);
    const target = loaded.snapshot.createTarget;
    if (!target) invalid(loaded.snapshot.createRefused ?? "New templates cannot be created here.");
    const taken = loaded.sources.find((source) => source.template?.id === params.id);
    if (taken) invalid(`Template ID ${params.id} already exists in ${this.display(taken.path)}. Choose another ID.`);
    const rel = posix.join(target.folder, `${params.id}.md`);
    const config = parseOrreryConfig(loaded.view.config.parsed);
    if (!coveredBy(config.templates, rel, this.options.baseDir))
      invalid(
        `${rel} is not in the configuration's templates paths: add ${target.pattern ?? `${target.folder === "." ? "" : `${target.folder}/`}**/*.md`} to the configuration first.`,
      );
    const path = resolve(this.options.baseDir, rel);
    await this.existingFolder(path);
    if (
      await lstat(path).catch((error: unknown) => {
        if ((error as { code?: string }).code !== "ENOENT") throw error;
        return undefined;
      })
    )
      invalid(`A file already exists at ${rel}, and it is never overwritten. Choose another ID.`);
    let text: string;
    if (params.from) {
      const origin = loaded.sources.find((source) => source.key === params.from!.key);
      if (!origin?.template || origin.revision !== params.from.expectedSourceRevision)
        refuse("The template to copy changed. Read the catalog and choose it again.");
      text = withIdentity(origin.text, params.id, params.name);
    } else text = skeleton(params.id, params.name);
    let parsed: PromptTemplate;
    try {
      parsed = parsePromptTemplate(text);
    } catch {
      invalid("The template to copy has front matter that cannot carry a new ID. Repair it first.");
    }
    if (parsed.id !== params.id) invalid("The template to copy has front matter that cannot carry a new ID.");
    await authorize();
    this.fence(await this.loaded(params.target), params);
    if (this.variants.size >= 500) this.variants.delete(this.variants.keys().next().value!);
    const key = assetKey(path);
    this.variants.set(key, {
      path,
      id: params.id,
      catalog: loaded.snapshot.catalogRevision,
      generation: loaded.snapshot.generation,
    });
    return { key, path: rel, text };
  }
  async save(candidate: TemplateSourceCandidate, candidateRevision: string, authorize: () => Promise<void>) {
    return this.options.exclusive(async () => {
      await authorize();
      const loaded = await this.loaded(candidate.target);
      const result = this.candidate(loaded, candidate);
      if (result.review.candidateRevision !== candidateRevision) refuse("Reviewed template content changed.");
      const wrong = result.review.errors[0];
      if (wrong) invalid(`Template validation refused this source. ${wrong.message} The draft is kept.`);
      const exists = loaded.sources.some((source) => source.key === candidate.key);
      // A new template (#1379) saves into a folder that already exists; none is made.
      await this.writable(result.source.path);
      await authorize();
      this.fence(await this.loaded(candidate.target), candidate);
      await atomicSource(result.source.path, candidate.text, !exists);
      await this.recordHistory([
        { key: candidate.key, revision: result.source.revision, at: new Date().toISOString() },
      ]);
      this.variants.delete(candidate.key);
      await this.options.changed();
      const snapshot = (await this.loaded(candidate.target)).snapshot;
      await authorize();
      if (
        snapshot.generation !== candidate.expectedConfigGeneration ||
        snapshot.assets.find((source) => source.key === candidate.key)?.revision !== result.source.revision
      )
        refuse("Saved source changed before acknowledgement. Read and reconcile.");
      return { status: "saved" as const, candidateRevision, snapshot };
    });
  }
  /**
   * Delete a saved template's file (#1378). Refused, with the uses named, while any step or
   * template uses it: a delete never leaves a reference dangling and never rewrites one. The
   * file must still be the reviewed bytes, a regular file inside the configuration directory
   * reached without a symlink; it is removed under the writer lock and nothing else is touched.
   */
  async remove(params: TemplateDeleteParams, authorize: () => Promise<void>): Promise<TemplateDeleteResult> {
    return this.options.exclusive(async () => {
      await authorize();
      const loaded = await this.loaded(params.target);
      this.fence(loaded, params);
      const source = loaded.sources.find((item) => item.key === params.key);
      if (!source || source.revision !== params.expectedSourceRevision)
        refuse("Prompt template changed since it was read. Read the catalog and review the delete again.");
      const path = this.display(source.path);
      const { usedBy, unchecked } = this.uses(loaded, source.key);
      if (params.validateOnly) return { written: false, path, usedBy, unchecked, snapshot: loaded.snapshot };
      const unused = (scan: { usedBy: string[]; unchecked: string[] }) => {
        if (scan.usedBy.length)
          invalid(
            `Prompt template ${source.template?.id ?? path} is used by ${scan.usedBy.map(useLabel).join(", ")}. Choose another template there first, then delete it.`,
          );
        // Fail closed: a source that cannot be read for references may use this template.
        if (scan.unchecked.length)
          invalid(
            `Could not check ${scan.unchecked.join(", ")} for uses of this template, because ${scan.unchecked.length === 1 ? "it does" : "they do"} not parse. Repair ${scan.unchecked.length === 1 ? "it" : "them"} first, then delete it.`,
          );
      };
      unused({ usedBy, unchecked });
      await this.writable(source.path);
      const reviewed = await lstat(source.path, { bigint: true });
      if (!reviewed.isFile() || reviewed.isSymbolicLink()) invalid("Prompt template is no longer a regular file.");
      await authorize();
      // The final guard: the same fence, the same bytes, a complete scan with no use, the same file.
      const current = await this.loaded(params.target);
      this.fence(current, params);
      if (current.sources.find((item) => item.key === params.key)?.revision !== params.expectedSourceRevision)
        refuse("Prompt template changed since it was read. Read the catalog and review the delete again.");
      unused(this.uses(current, params.key));
      const now = await lstat(source.path, { bigint: true });
      if (!now.isFile() || now.isSymbolicLink() || now.dev !== reviewed.dev || now.ino !== reviewed.ino)
        refuse("Prompt template file was replaced since it was read. Read the catalog and review the delete again.");
      await unlink(source.path);
      await this.options.changed();
      const snapshot = (await this.loaded(params.target)).snapshot;
      await authorize();
      if (snapshot.assets.some((asset) => asset.key === params.key))
        refuse("Prompt template came back before acknowledgement. Read and reconcile.");
      return { written: true, path, usedBy: [], unchecked: [], snapshot };
    });
  }
  /**
   * Rename a saved template's id (#1606), updating every use of it in the same reviewed change:
   * each workflow step and decision-agent source that selects it (published at its next
   * version), every `{{> id}}` include of it in another template or in a workflow's own text,
   * and its own front matter. The file moves to `<newId>.md` in the same templates folder when
   * it was named for its id and that folder exists and is configured; otherwise it keeps its
   * name. `validateOnly` is the review; the rename names its `reviewToken`. Refused while a
   * configured source does not parse, while the new id is taken, or while a use cannot be
   * rewritten exactly (one shared through a YAML alias with other text). One generation is
   * activated, and every file is put back if activation refuses it. Unpublished workflow drafts
   * are named, never rewritten.
   */
  async rename(params: TemplateRenameParams, authorize: () => Promise<void>): Promise<TemplateRenameResult> {
    return this.options.exclusive(async () => {
      await authorize();
      const loaded = await this.loaded(params.target);
      this.fence(loaded, params);
      const plan = await this.renamePlan(loaded, params);
      if (params.validateOnly) {
        await authorize();
        return plan.review;
      }
      if (plan.review.reviewToken !== params.reviewToken) refuse(RENAME_STALE);
      renamable(plan.review);
      for (const path of [...plan.files.map((file) => file.path), plan.newPath]) await this.writable(path);
      await authorize();
      // The final guard: the same fence, the same bytes, the same review.
      const current = await this.loaded(params.target);
      this.fence(current, params);
      const again = await this.renamePlan(current, params);
      if (again.review.reviewToken !== params.reviewToken) refuse(RENAME_STALE);
      renamable(again.review);

      /* Every write, with what was there before (undefined: nothing), undone newest first and
         only while the bytes on disk are still the ones this rename wrote. */
      const written: { path: string; text: string; previous: string | undefined }[] = [];
      const removed: { path: string; text: string }[] = [];
      /* What rollback could not put back, and why. Another writer's edit is never overwritten: it is
         kept and reported, so a partial recovery is never presented as a full one. */
      const restore = async (cause: unknown): Promise<never> => {
        const left: string[] = [];
        const failed = (path: string, error: unknown) =>
          left.push(`${this.display(path)} (${error instanceof Error ? error.message : String(error)})`);
        for (const item of removed.reverse()) {
          try {
            await atomicSource(item.path, item.text, true);
          } catch (error) {
            if ((error as { code?: string }).code !== "EEXIST") failed(item.path, error);
            else if ((await this.present(item.path).catch(() => undefined)) !== item.text)
              left.push(`${this.display(item.path)} (another writer created it again; their file was kept)`);
          }
        }
        for (const item of written.reverse()) {
          try {
            if ((await this.present(item.path)) !== item.text) {
              left.push(`${this.display(item.path)} (another writer changed it after the rename; their edit was kept)`);
              continue;
            }
            if (item.previous === undefined) await unlink(item.path);
            else await atomicSource(item.path, item.previous, false);
          } catch (error) {
            failed(item.path, error);
          }
        }
        await this.options.changed().catch(() => {});
        if (left.length)
          throw new OrreryError(
            "CONFIG_INVALID",
            `Renaming failed (${cause instanceof Error ? cause.message : String(cause)}) and could not put back ${left.join("; ")}. The other files were put back; reconcile ${left.length === 1 ? "that file" : "those files"} by hand.`,
          );
        throw cause;
      };
      /* At each mutation boundary: the file is still exactly the bytes the review planned from, or
         the rename stops before touching it, so another writer's edit is never replaced or removed. */
      const unchanged = async (path: string, text: string | undefined) => {
        if ((await this.present(path)) !== text)
          refuse(`${this.display(path)} changed since review. Nothing of it was overwritten. Review the rename again.`);
      };
      let apply: ConfigApplyResult;
      try {
        for (const file of again.files) {
          if (file.path === again.source.path && again.newPath !== again.source.path) {
            // Moved: the new file is created exclusively, then the old one goes.
            await atomicSource(again.newPath, file.next, true).catch((error: unknown) => {
              if ((error as { code?: string }).code === "EEXIST")
                invalid(`A file is already at ${again.review.newPath}. Choose another id.`);
              throw error;
            });
            written.push({ path: again.newPath, text: file.next, previous: undefined });
            await unchanged(file.path, file.text);
            await unlink(file.path);
            removed.push({ path: file.path, text: file.text });
          } else {
            await unchanged(file.path, file.text);
            await atomicSource(file.path, file.next, false);
            written.push({ path: file.path, text: file.next, previous: file.text });
          }
        }
        // The renamed template's history follows it to its new file, and is put back with the rest.
        if (again.newPath !== again.source.path) {
          const history = await this.rekeyedHistory(again.source.key, assetKey(again.newPath));
          if (history) {
            await this.writable(history.path);
            await unchanged(history.path, history.previous);
            await atomicSource(history.path, history.text, false);
            written.push(history);
          }
        }
        await this.options.changed();
        apply = await this.options.applyLocked(
          {
            expectedRevision: current.view.config.revision,
            expectedGeneration: current.snapshot.generation,
            validateOnly: false,
          },
          async () => {
            await authorize();
            for (const item of written)
              if ((await this.present(item.path)) !== item.text)
                refuse(`${this.display(item.path)} changed during activation.`);
            for (const item of removed)
              if ((await this.present(item.path)) !== undefined)
                refuse(`${this.display(item.path)} came back during activation.`);
          },
        );
      } catch (error) {
        return restore(error);
      }
      if (apply.outcome === "invalid") {
        const first = apply.validation.errors[0];
        return restore(
          new OrreryError(
            "CONFIG_INVALID",
            first
              ? `Activation refused the renamed template: ${first.path}: ${first.message}`
              : "Activation refused the renamed template.",
          ),
        );
      }
      // Activation is recorded as Apply records it, for the templates this rename wrote.
      const after = await this.loaded(params.target);
      if (apply.outcome === "applied")
        await this.recordHistory(
          after.sources
            .filter((source) => written.some((item) => resolve(item.path) === resolve(source.path)))
            .map((source) => ({
              key: source.key,
              revision: source.revision,
              generation: apply.status.activeGeneration,
              at: new Date().toISOString(),
            })),
        );
      await authorize();
      return { ...again.review, renamed: true, apply, snapshot: after.snapshot };
    });
  }
  /** The bytes at `path`, or undefined when nothing is there. */
  private async present(path: string): Promise<string | undefined> {
    try {
      return await this.text(path);
    } catch (error) {
      if (["ENOENT", "ENOTDIR"].includes((error as { code?: string }).code ?? "")) return undefined;
      throw error;
    }
  }
  /**
   * The rename's review and every file it writes, with the bytes each was read as. Throws
   * `CONFIG_INVALID` for what no review can resolve: a new id that is taken or the same, a
   * template that does not parse, a pack variant it would strand or adopt, a file at the new path.
   */
  private async renamePlan(
    loaded: Loaded,
    params: TemplateRenameParams,
  ): Promise<{
    review: TemplateRenameResult;
    source: Source;
    newPath: string;
    files: { path: string; text: string; next: string }[];
  }> {
    const source = loaded.sources.find((item) => item.key === params.key);
    if (!source || source.revision !== params.expectedSourceRevision) refuse(RENAME_STALE);
    if (!source.template) invalid("This prompt template does not parse. Repair its front matter first.");
    const id = source.template.id;
    const { newId } = params;
    if (newId === id) invalid("The new id is the same as the old one.");
    const taken = loaded.sources.find((item) => item.template?.id === newId);
    if (taken) invalid(`Template ID ${newId} already exists in ${this.display(taken.path)}. Choose another ID.`);
    // A pack variant is `<pack>/<id>`: renaming the base would strand it, and a variant of the new id would adopt this one.
    const variantOf = (base: string) =>
      loaded.sources
        .map((item) => item.template?.id)
        .filter(
          (other): other is string => !!other && other.includes("/") && other.slice(other.indexOf("/") + 1) === base,
        );
    const stranded = variantOf(id);
    if (stranded.length)
      invalid(
        `${stranded.join(", ")} ${stranded.length === 1 ? "is a pack variant" : "are pack variants"} of ${id} and would no longer override it. Rename or delete ${stranded.length === 1 ? "it" : "them"} first.`,
      );
    const adopted = variantOf(newId);
    if (adopted.length)
      invalid(
        `${adopted.join(", ")} would become ${adopted.length === 1 ? "a pack variant" : "pack variants"} of ${newId}. Choose another ID.`,
      );
    const unchecked = this.uses(loaded, source.key).unchecked;
    const updates: string[] = [];
    const files: { path: string; text: string; next: string }[] = [];
    const sources = loaded.sources.map((item) => ({ ...item }));
    const workflows = [...loaded.workflows];
    // Rewrites are only worked out once nothing is unchecked; the refusal names what is.
    if (!unchecked.length) {
      for (const [index, item] of workflows.entries()) {
        const rewrite = rewriteWorkflowUses(item.text, id, newId, item.path, this.display(item.path));
        if (!rewrite) continue;
        updates.push(...rewrite.uses);
        files.push({ path: item.path, text: item.text, next: rewrite.text });
        workflows[index] = { ...item, text: rewrite.text, workflow: parseWorkflow(rewrite.text, item.path) };
      }
      for (const [index, item] of sources.entries()) {
        if (item.key === source.key || !item.template || !templateReferences(item.template.body).includes(id)) continue;
        const next = rewriteIncludes(item.text, id, newId, this.display(item.path));
        updates.push(`template:${item.template.id}`);
        files.push({ path: item.path, text: item.text, next });
        sources[index] = { key: item.key, path: item.path, text: next, revision: sha256(next) };
      }
    }
    const next = withId(source.text, id, newId, this.display(source.path));
    files.push({ path: source.path, text: source.text, next });
    const newPath = await this.renameTarget(loaded, source.path, id, newId);
    const own = sources.findIndex((item) => item.key === source.key);
    sources[own] = { key: assetKey(newPath), path: newPath, text: next, revision: sha256(next) };
    // The catalog as it will be: still exactly valid, every use of the old id gone.
    if (!unchecked.length) {
      const errors = catalogDiagnostics(sources, workflows, (path) => this.display(path));
      if (errors.length)
        invalid(`The renamed catalog would not be valid: ${errors[0]!.message} Repair it before renaming.`);
      if (
        sources.some((item) => item.template && templateReferences(item.template.body).includes(id)) ||
        workflows.some((item) => selections(item.workflow).some((choice) => choice.templateId === id))
      )
        invalid(`Could not rewrite every use of ${id}. Change them by hand first.`);
    }
    const drafts = await this.draftsUsing(loaded, id);
    const path = this.display(source.path);
    const shownNew = this.display(newPath);
    const reviewToken = sha256(
      JSON.stringify([
        loaded.snapshot.catalogRevision,
        loaded.snapshot.generation,
        source.key,
        source.revision,
        id,
        newId,
        path,
        shownNew,
        updates,
        unchecked,
        drafts,
      ]),
    );
    return {
      review: {
        renamed: false,
        id,
        newId,
        path,
        newPath: shownNew,
        updates,
        unchecked,
        drafts,
        reviewToken,
        snapshot: loaded.snapshot,
      },
      source,
      newPath,
      files,
    };
  }
  /**
   * Where the renamed template is saved: `<newId><ext>` under the same templates folder when the
   * file is named for its id (`<folder>/<id><ext>`), the new file's folder already exists as a
   * real folder (none is made) and a configured pattern takes the new path; else its own file.
   * A file already at that path refuses the rename.
   */
  private async renameTarget(loaded: Loaded, path: string, id: string, newId: string): Promise<string> {
    const ext = extname(path);
    const named = join(...id.split("/")) + ext;
    if (!path.endsWith(`${sep}${named}`)) return path;
    const root = path.slice(0, path.length - named.length);
    const moveTo = join(root, ...newId.split("/")) + ext;
    const config = parseOrreryConfig(loaded.view.config.parsed);
    if (!coveredBy(config.templates, this.display(moveTo), this.options.baseDir)) return path;
    const folder = await lstat(dirname(moveTo)).catch(() => undefined);
    if (!folder?.isDirectory() || folder.isSymbolicLink()) return path;
    if (await lstat(moveTo).catch(() => undefined))
      invalid(`A file is already at ${this.display(moveTo)}. Choose another ID.`);
    return moveTo;
  }
  /**
   * The workflows whose unpublished drafts name `id` (a step's template, an include, a starter
   * template) or cannot be read to check, sorted. Drafts live in `.drafts/` beside each
   * configured workflow's folder and in `.drafts/new/`. Read only to name them.
   */
  private async draftsUsing(loaded: Loaded, id: string): Promise<string[]> {
    const dirs = new Set<string>([
      join(this.options.baseDir, ".drafts", "new"),
      ...[...loaded.workflows.map((item) => item.path), ...loaded.unparsedWorkflows].map((path) =>
        join(dirname(path), ".drafts"),
      ),
    ]);
    const found = new Set<string>();
    let seen = 0;
    for (const dir of dirs) {
      const names = await readdir(dir).catch(() => [] as string[]);
      for (const name of names.filter((entry) => entry.endsWith(".json")).sort()) {
        if (++seen > 500) invalid("Too many workflow drafts to search.");
        const workflowId = name.slice(0, name.lastIndexOf("@") > 0 ? name.lastIndexOf("@") : -".json".length);
        try {
          const stat = await lstat(join(dir, name));
          if (!stat.isFile() || stat.isSymbolicLink() || stat.size > MAX_DRAFT_BYTES) throw new Error("unbounded");
          const record = JSON.parse(await readFile(join(dir, name), "utf8")) as {
            text?: unknown;
            templates?: { id?: unknown }[];
          };
          if (typeof record.text !== "string") throw new Error("no text");
          // A draft is always YAML text, whatever its workflow file is.
          const workflow = parseWorkflow(record.text, `${workflowId}.yaml`);
          if (
            selections(workflow).some((choice) => choice.templateId === id) ||
            stringsIn(workflow).some((value) => renamePartial(value, id, id).count > 0) ||
            (record.templates ?? []).some((template) => template?.id === id)
          )
            found.add(workflowId);
        } catch {
          found.add(`${workflowId} (could not be read)`);
        }
      }
    }
    return [...found].sort();
  }
  /** The history file with the renamed template's rows moved to its new file's key, or undefined when it has none. */
  private async rekeyedHistory(
    from: string,
    to: string,
  ): Promise<{ path: string; text: string; previous: string } | undefined> {
    const path = this.historyPath();
    const previous = await this.present(path);
    if (previous === undefined) return undefined;
    const history = await this.historyEntries();
    if (!history.some((entry) => entry.key === from)) return undefined;
    const text = JSON.stringify(history.map((entry) => (entry.key === from ? { ...entry, key: to } : entry))) + "\n";
    return { path, text, previous };
  }
  async publish(params: TemplatePublicationParams, authorize: () => Promise<void>): Promise<ConfigApplyResult> {
    return this.options.exclusive(async () => {
      let reviewed: Source[] = [];
      const recheck = async () => {
        await authorize();
        const current = await this.loaded(params.target);
        this.fence(current, params);
        if (current.snapshot.configRevision !== params.expectedConfigRevision) refuse("Saved configuration changed.");
        const wrong = current.snapshot.errors[0];
        if (wrong) invalid(`Saved catalog is invalid. ${wrong.message} Then apply again.`);
        reviewed = current.sources;
      };
      await recheck();
      const result = await this.options.applyLocked(
        {
          expectedRevision: params.expectedConfigRevision,
          expectedGeneration: params.expectedConfigGeneration,
          validateOnly: params.validateOnly ?? false,
        },
        recheck,
      );
      if (!params.validateOnly && result.outcome === "applied") {
        await this.recordHistory(
          reviewed.map((source) => ({
            key: source.key,
            revision: source.revision,
            generation: result.status.activeGeneration,
            at: new Date().toISOString(),
          })),
        );
      }
      return result;
    });
  }
  /** A workspace with only the history's name from before the rename keeps using it. */
  private historyPath(): string {
    return pathInPlace(
      this.options.baseDir,
      ".orrery-template-history.json",
      ".orca-template-history.json", // rename-keep: the history's name before the rename
    );
  }
  private async historyEntries(): Promise<{ key: string; revision: string; at: string; generation?: string }[]> {
    try {
      const text = await this.text(this.historyPath());
      const parsed: unknown = JSON.parse(text);
      if (!Array.isArray(parsed)) invalid("Template history metadata is invalid.");
      return parsed.map((entry: unknown) => {
        if (!entry || typeof entry !== "object" || typeof (entry as { key?: unknown }).key !== "string")
          invalid("Template history metadata is invalid.");
        const key = (entry as { key: string }).key;
        const row = TemplateHistoryResultSchema.shape.entries.element.parse(entry);
        const { generation, ...rest } = row;
        return { key, ...rest, ...(generation === undefined ? {} : { generation }) };
      });
    } catch (error) {
      if ((error as { code?: string }).code === "ENOENT") return [];
      throw error;
    }
  }
  private async recordHistory(
    entries: { key: string; revision: string; at: string; generation?: string }[],
  ): Promise<void> {
    const path = this.historyPath();
    const history = await this.historyEntries();
    const next = [...history, ...entries].filter(
      (entry, index, all) =>
        all.findIndex(
          (other) =>
            other.key === entry.key && other.revision === entry.revision && other.generation === entry.generation,
        ) === index,
    );
    const text = JSON.stringify(next) + "\n";
    if (text.length > 262_144)
      invalid("Template revision history reached its bound. Source was saved; read and reconcile before retrying.");
    await this.writable(path);
    await atomicSource(path, text, history.length === 0 && !(await lstat(path).catch(() => undefined)));
  }
  async history(key: string, target: TemplateSourceCandidate["target"], authorize: () => Promise<void>) {
    await authorize();
    const loaded = await this.loaded(target);
    if (!loaded.sources.some((source) => source.key === key)) refuse("Template history source is unavailable.");
    const entries = (await this.historyEntries())
      .filter((entry) => entry.key === key)
      .map(({ key: _key, ...entry }) => entry);
    await authorize();
    return { scope: "acknowledged-local-revisions" as const, entries };
  }
}

/**
 * New sources use exclusive creation; existing files use temp + rename under the shared writer lock. Either
 * way the text and then its name are flushed, so what was saved is still there after a power cut.
 * Workflow draft publication (workflow-drafts.ts) writes workflow and layout files the same way.
 */
export async function atomicSource(path: string, text: string, create: boolean): Promise<void> {
  const stat = create ? undefined : await lstat(path);
  if (stat && (!stat.isFile() || stat.isSymbolicLink())) invalid("Asset is no longer a regular file.");
  const temp = `${path}.${randomUUID()}.tmp`;
  try {
    const handle = await open(temp, "wx", stat ? stat.mode & 0o777 : 0o600);
    try {
      await handle.writeFile(text, "utf8");
      await handle.sync();
    } finally {
      await handle.close();
    }
    if (create) await link(temp, path);
    else await rename(temp, path);
    await syncFolderOf(path);
  } finally {
    await unlink(temp).catch(() => {});
  }
}

/** Refuses a rename that cannot be checked completely: a configured source that does not parse. */
function renamable(review: TemplateRenameResult): void {
  if (review.unchecked.length)
    invalid(
      `Could not check ${review.unchecked.join(", ")} for uses of this template, because ${review.unchecked.length === 1 ? "it does" : "they do"} not parse. Repair ${review.unchecked.length === 1 ? "it" : "them"} first, then rename.`,
    );
}

/** Every string value in parsed data, at any depth. */
function stringsIn(value: unknown): string[] {
  if (typeof value === "string") return [value];
  if (Array.isArray(value)) return value.flatMap(stringsIn);
  if (value && typeof value === "object") return Object.values(value).flatMap(stringsIn);
  return [];
}

/** `value` with every string's partial includes of `id` renamed, at any depth: what a rewrite must produce. */
function renamedIn(value: unknown, id: string, newId: string): unknown {
  if (typeof value === "string") return renamePartial(value, id, newId).text;
  if (Array.isArray(value)) return value.map((item) => renamedIn(item, id, newId));
  if (value && typeof value === "object")
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, renamedIn(item, id, newId)]));
  return value;
}

/** The step a YAML path is inside, named as `selections` names it, or the dotted path outside any step. */
function stepAt(path: (string | number)[]): string {
  const at = path.lastIndexOf("nodes");
  if (at < 0 || at + 1 >= path.length) return path.join(".");
  return path
    .slice(0, at + 2)
    .filter((part) => part !== "nodes" && part !== "graph")
    .join("::");
}

/**
 * A workflow's source with every use of template `id` renamed to `newId`, comments kept, at its
 * next version, and the uses it rewrote (`workflow:step`, `text:workflow:step`); undefined when it
 * has none. Refused unless the result parses to exactly the workflow with those uses renamed: a
 * use shared through a YAML alias with other text cannot be rewritten alone.
 */
function rewriteWorkflowUses(
  text: string,
  id: string,
  newId: string,
  path: string,
  shown: string,
): { text: string; uses: string[] } | undefined {
  const before = parseWorkflow(text, path);
  const chosen = selections(before).filter((choice) => choice.templateId === id);
  const document = parseDocument(text);
  if (document.errors.length) invalid(`${shown} does not parse.`);
  const original: unknown = document.toJS();
  const included = new Set<string>();
  const walk = (node: unknown, at: (string | number)[]) => {
    if (isScalar(node)) {
      if (typeof node.value !== "string") return;
      const renamed = renamePartial(node.value, id, newId);
      if (!renamed.count) return;
      node.value = renamed.text;
      included.add(`text:${before.id}:${stepAt(at)}`);
    } else if (isMap(node)) {
      for (const pair of node.items)
        walk(pair.value, [...at, isScalar(pair.key) ? String(pair.key.value) : String(pair.key)]);
    } else if (isSeq(node)) node.items.forEach((item, index) => walk(item, [...at, index]));
  };
  walk(document.contents, []);
  if (!chosen.length && !included.size) return undefined;
  for (const choice of chosen) document.setIn([...choice.path, "template"], newId);
  const version = nextWorkflowVersion(before.version);
  document.set("version", version);
  const next = document.toString();
  // Exactly what was asked for and nothing more: the old data, includes renamed, each chosen
  // template field set, the version counted up.
  const expected = renamedIn(original, id, newId) as Record<string, unknown>;
  for (const choice of chosen) {
    let at: unknown = expected;
    for (const part of choice.path) at = (at as Record<string | number, unknown>)[part];
    (at as Record<string, unknown>).template = newId;
  }
  expected.version = version;
  let after: unknown;
  try {
    parseWorkflow(next, path);
    after = parseDocument(next).toJS();
  } catch {
    after = undefined;
  }
  if (!isDeepStrictEqual(after, expected))
    invalid(
      `${shown} uses ${id} through a YAML alias or in a way that cannot be rewritten alone. Change it by hand first.`,
    );
  return { text: next, uses: [...chosen.map((choice) => `${before.id}:${choice.nodeId}`), ...included] };
}

const FRONT_MATTER = /^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/;

/** A template's source with its body's `{{> id}}` includes renamed, the front matter kept byte for byte. */
function rewriteIncludes(text: string, id: string, newId: string, shown: string): string {
  const head = FRONT_MATTER.exec(text)?.[0] ?? "";
  const renamed = renamePartial(text.slice(head.length), id, newId);
  const next = head + renamed.text;
  const before = parsePromptTemplate(text);
  let after: PromptTemplate | undefined;
  try {
    after = parsePromptTemplate(next);
  } catch {
    after = undefined;
  }
  if (!renamed.count || !isDeepStrictEqual(after, { ...before, body: renamePartial(before.body, id, newId).text }))
    invalid(`Could not rewrite the includes of ${id} in ${shown}. Change them by hand first.`);
  return next;
}

/** A template's source with its front matter `id` replaced in place, everything else kept byte for byte. */
function withId(text: string, id: string, newId: string, shown: string): string {
  const match = FRONT_MATTER.exec(text);
  if (!match) invalid(`${shown} has no front matter to carry the new ID.`);
  const document = parseDocument(match[1]!);
  const idNode = document.get("id", true);
  if (document.errors.length || !isScalar(idNode) || idNode.value !== id || !idNode.range)
    invalid(`The ID in ${shown} is not a plain value that can be rewritten. Change it by hand first.`);
  const start = match[0].indexOf(match[1]!);
  const next = text.slice(0, start + idNode.range[0]) + JSON.stringify(newId) + text.slice(start + idNode.range[1]);
  let after: PromptTemplate | undefined;
  try {
    after = parsePromptTemplate(next);
  } catch {
    after = undefined;
  }
  if (!isDeepStrictEqual(after, { ...parsePromptTemplate(text), id: newId }))
    invalid(`Could not rewrite the ID in ${shown}. Change it by hand first.`);
  return next;
}

/** A use as people read it: `workflow:step` becomes "step S of workflow W", `template:id` "template id". */
function useLabel(use: string): string {
  if (use.startsWith("template:")) return `template ${use.slice("template:".length)}`;
  const colon = use.indexOf(":");
  return colon < 0 ? use : `step ${use.slice(colon + 1)} of workflow ${use.slice(0, colon)}`;
}

/** A new template's source: front matter with its id and name, and a body to replace. */
function skeleton(id: string, name: string): string {
  return [
    "---",
    `id: ${JSON.stringify(id)}`,
    `name: ${JSON.stringify(name)}`,
    'version: "1"',
    "# Artifact kinds this prompt reads, such as spec; each is artifacts.<kind>.content in the body.",
    "requires: []",
    "---",
    "Describe what the agent should do in this step, what it should read and what it should produce.",
    "",
  ].join("\n");
}

/**
 * A copy of `text` under a new id and name: the front matter's `id` and `name` are replaced,
 * or added, and everything else is kept, comments included. Without front matter, the copy
 * gets the skeleton's and the whole text is its body.
 */
function withIdentity(text: string, id: string, name: string): string {
  const match = /^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/.exec(text);
  if (!match) return skeleton(id, name).replace(/\n[^\n]*\n$/, "\n") + text;
  const document = parseDocument(match[1]!);
  if (document.errors.length || !document.contents || !("set" in document.contents))
    invalid("The template to copy has front matter that cannot carry a new ID. Repair it first.");
  document.set("id", id);
  document.set("name", name);
  const newline = match[0].includes("\r\n") ? "\r\n" : "\n";
  const front = document.toString().trimEnd().split("\n").join(newline);
  return `---${newline}${front}${newline}---${newline}${text.slice(match[0].length)}`;
}

/** Preview only: preserve source bytes, never resolve secrets, withhold identifiable literal credentials. */
function redactPreview(text: string, config: unknown): string {
  const needles = new Set<string>();
  function walk(value: unknown, sensitive = false): void {
    if (typeof value === "string" && sensitive && value) needles.add(value);
    else if (Array.isArray(value)) value.forEach((item) => walk(item, sensitive));
    else if (value && typeof value === "object")
      for (const [key, item] of Object.entries(value))
        walk(item, sensitive || /(?:token|secret|password|credential|api[_-]?key|authorization)/i.test(key));
  }
  walk(config);
  for (const needle of [...needles].sort((a, b) => b.length - a.length)) text = text.replaceAll(needle, "[REDACTED]");
  return redactCredentials(text);
}
