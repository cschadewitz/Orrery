/**
 * The configuration model: `config.get`, `config.set` and the `config.changed` push, over
 * the workspace's two configuration documents (#174, #266).
 *
 * **Two documents, one method.** `orrery.config.yaml` is hand-written and full of comments;
 * `orrery.permissions.json` is the ADR 0009 sidecar, machine-written, and the only place a
 * standing grant lives. A screen that showed one without the other could not show the
 * effective permission policy at all, so `config.get` returns both and `config.set` names
 * which one it writes.
 *
 * **A YAML write never re-serialises the parsed config.** `stringify(OrreryConfigSchema.parse(x))`
 * would be one line of code and would destroy the file: every default in the schema would
 * materialise into the text, and every comment in it would vanish. So a `patch` edits the
 * `yaml` package's `Document` - the comment-preserving representation - with `setIn` and
 * `deleteIn`, and a `text` write stores the bytes the client sent, verbatim. Either way the
 * resulting text is parsed and schema-checked *before* it replaces the file, so a refusal
 * leaves the old file exactly as it was.
 *
 * **The sidecar is the exception, deliberately.** Both of its modes go through
 * `replacePermissionPolicyFile` in `@orrery/agents`, which takes the `link()` lock and writes
 * the fixed key order a machine write uses. That means a `text` write of the sidecar is
 * *canonicalised* rather than stored verbatim - reformatting is lost, though nothing else
 * is. It is the right trade for that file: it is generated, its whole reason for being JSON
 * with a fixed key order is that a rewrite should be a minimal diff (ADR 0009), and a second
 * writer that did not take the lock would lose exactly the race #266 asks to be tested - a
 * run answering "always" at the moment an operator saves an edit.
 *
 * **`revision` is a content hash, and it is compared under the write lock.** A client sends
 * back the revision it read; anything else is `CONFIG_STALE`, with both revisions, rather
 * than a write that wins by arriving second. There is no lease here: a configuration file is
 * not a run, and #160's lease story is about who may interpret a run, not who may edit a
 * file. What there is, is a lock per document, and the compare lives *inside* it - the YAML
 * under `<configFile>.lock` (`withFileLock`, the store's), the sidecar inside
 * `replacePermissionPolicyFile`'s `link()` lock, which is where `expectedRevision` is now
 * re-hashed. Compare-then-write as two steps had a window in it, and the thing that fitted
 * through the window was the sidecar case this file is about: a run answering "always"
 * between an operator's `config.get` and their `config.set`, whose grant the replace then
 * dropped without anybody being told.
 */
import { createHash } from "node:crypto";
import { mkdir, readFile, rename, rm } from "node:fs/promises";
import { dirname, join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { isMap, isSeq, parse as parseYaml, parseDocument, stringify as stringifyYaml, type Document } from "yaml";
import { permissionOverlayFor, replacePermissionPolicyFile, saveJudgedRule, writeBeside } from "@orrery/agents";
import {
  effectivePermissionPolicy,
  isJudgedPermissionRule,
  isOrreryError,
  isSidecarJudgedRule,
  isWildcardPermissionRule,
  permissionRuleExpired,
  OrreryError,
  OrreryConfigSchema,
  LEGACY_PERMISSION_POLICY_FILENAME,
  pathInPlace,
  PERMISSION_POLICY_FILENAME,
  PermissionPolicyFileSchema,
  systemClock,
  WritablePermissionPolicyFileSchema,
  type Clock,
  type ValidationContext,
  type PermissionPolicyFile,
  type RecordedPermissionRule,
} from "@orrery/core";
import {
  ProtocolFault,
  type ConfigApplyParams,
  type ConfigApplyResult,
  type ConfigGenerationStatus,
  type ConfigDocument,
  type ConfigDocumentView,
  type ConfigEffectivePolicy,
  type ConfigGetResult,
  type ConfigSetParams,
  type ConfigSetResult,
  type ConfigValidationError,
  type EffectiveJudgedRule,
  type EffectivePermissionRule,
  type PermissionsSaveJudgedRuleParams,
  type PermissionsSaveJudgedRuleResult,
} from "@orrery/protocol";
import { CONFIG_FILE_LOCK, withFileLock } from "@orrery/store";
import { describeConfigSchema, dottedPath, validationErrors } from "./config-schema.js";
import { describeConfigFormSchema } from "./config-form-schema.js";
import { effectiveCapabilities } from "./config-capabilities.js";
import { lowerConfigEdits } from "./config-collection-edits.js";
import { configReferenceErrors } from "./config-references.js";
import { TemplateAuthoringService } from "./template-authoring.js";
import { WorkflowDraftService } from "./workflow-drafts.js";

/** The default name a `config.set` creates when the workspace has no config file yet. */
export const DEFAULT_CONFIG_FILENAME = "orrery.config.yaml";

/** Structural seam: the engine provider is injected at bootstrap, never fabricated here. */
export interface ConfigGenerationProvider {
  effectiveConfig(): unknown;
  status(raw: unknown, revision: string): ConfigGenerationStatus;
  apply(
    raw: unknown,
    revision: string,
    expectedGeneration: string,
    validateOnly: boolean,
    recheck: () => Promise<void>,
  ): Promise<ConfigApplyResult>;
  onChange(
    listener: (status: ConfigGenerationStatus, workflows: { id: string; version: string; removed?: boolean }[]) => void,
  ): () => void;
  /** Why a daemon could not start with this candidate, when it waits for a restart (#2603). */
  restartProblem?(raw: unknown): Promise<ConfigValidationError | undefined>;
  /** The active generation's references, for validating a workflow draft (#180). */
  validationContext?(): ValidationContext;
  /** The `custom:*` node types the active generation has an executor for (#1376). */
  customNodeTypes?(): readonly string[];
}

export interface ConfigModelOptions {
  /** The directory the two documents live in - `OrreryApp.configDir`. */
  configDir: string;
  generations?: ConfigGenerationProvider;
  /**
   * The config file discovery actually found, when it found one. Absent means the workspace
   * is running on schema defaults; `config.get` reports `exists: false` at the path a
   * `config.set` would create, which is `<configDir>/orrery.config.yaml`.
   */
  configFile?: string | undefined;
  /**
   * The sidecar. Defaults to `orrery.permissions.json` in `configDir`, or the one from before the
   * rename when that is the only one there (`permissionPolicyPath` in @orrery/agents says why).
   */
  permissionsFile?: string | undefined;
  /** Injectable so a test can pin `asOf` and the notification's `at`. */
  clock?: Clock | undefined;
}

/** What a `config.changed` frame carries, before a subscription stamps its own id on it. */
export interface ConfigChange {
  document: ConfigDocument;
  revision: string;
  path: string;
  at: string;
  kind?: "saved" | "activated";
  generation?: ConfigGenerationStatus;
  workflows?: { id: string; version: string; removed?: boolean }[];
}

/**
 * The two configuration documents, read and written.
 *
 * It is a `config.changed` source as well as a method implementation: `subscriptions.ts`
 * attaches to `onChange` exactly as it attaches to the agent health tracker, because the
 * frame has the same shape of life - no run, no cursor, nothing to replay.
 */
export class ConfigModel {
  readonly templates: TemplateAuthoringService;
  /** Workflow drafts (#180): edited beside the workflow, published through the same lock and apply. */
  readonly workflowDrafts: WorkflowDraftService;
  private readonly generations: ConfigGenerationProvider | undefined;
  private readonly configFile: string;
  private readonly permissionsFile: string;
  private readonly clock: Clock;
  private readonly listeners = new Set<(change: ConfigChange) => void>();

  constructor(opts: ConfigModelOptions) {
    this.configFile = opts.configFile ?? join(opts.configDir, DEFAULT_CONFIG_FILENAME);
    this.permissionsFile =
      opts.permissionsFile ??
      pathInPlace(opts.configDir, PERMISSION_POLICY_FILENAME, LEGACY_PERMISSION_POLICY_FILENAME);
    this.clock = opts.clock ?? systemClock;
    this.generations = opts.generations;
    this.templates = new TemplateAuthoringService({
      baseDir: opts.configDir,
      readConfig: () => this.get(),
      exclusive: (command) => this.exclusive(command),
      applyLocked: (params, recheck) => this.applyLocked(params, recheck),
      changed: () => this.announce("config"),
    });
    this.workflowDrafts = new WorkflowDraftService({
      baseDir: opts.configDir,
      readConfig: () => this.get(),
      exclusive: (command) => this.exclusive(command),
      applyLocked: (params, recheck) => this.applyLocked(params, recheck),
      validationContext: () => {
        try {
          return this.generations?.validationContext?.();
        } catch {
          return undefined;
        }
      },
      customNodeTypes: () => {
        try {
          return this.generations?.customNodeTypes?.();
        } catch {
          return undefined;
        }
      },
      clock: this.clock,
    });
    this.generations?.onChange((generation, workflows) => {
      const change: ConfigChange = {
        document: "config",
        path: this.configFile,
        revision: generation.activeRevision,
        at: this.clock.isoNow(),
        kind: "activated",
        generation,
        workflows,
      };
      for (const listener of this.listeners) {
        try {
          listener(change);
        } catch {
          /* notification isolation */
        }
      }
    });
  }

  /** Run `command` as the only writer of the workspace's configuration: these documents, templates, workflows, suites. */
  async exclusive<T>(command: () => Promise<T>): Promise<T> {
    await mkdir(dirname(this.configFile), { recursive: true });
    return withFileLock(`${this.configFile}.lock`, command, CONFIG_FILE_LOCK);
  }

  /** Where each document is. Public so `orrery serve` can say what it is serving. */
  pathOf(document: ConfigDocument): string {
    return document === "config" ? this.configFile : this.permissionsFile;
  }

  /**
   * Subscribe to writes of either document. Returns the detach, like every other listener
   * seam in this package.
   */
  onChange(listener: (change: ConfigChange) => void): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  /**
   * Announce a document somebody else wrote. `inputs.answer` with `always` appends to the
   * sidecar through `recordAlwaysDecision`, which knows nothing about subscriptions, so the
   * control model calls this afterwards - a config screen has to see Orrery's own writes, not
   * only the operator's (ADR 0009: the sidecar is meant to be read).
   */
  async announce(document: ConfigDocument): Promise<void> {
    const view = await this.read(document);
    this.publish(view);
  }

  /**
   * `config.get`: both documents, the schema a form renders, and the effective permission
   * policy the two of them add up to.
   *
   * Editor bytes are unredacted and require config.read authority. The generation provider
   * reports saved versus active state; the effective policy uses active config plus the
   * current sidecar. A saved draft must never masquerade as the running permission policy.
   */
  /** Allowlisted operator projection: never constructs the raw config editor response. */
  async operatorStatus(): Promise<ConfigGenerationStatus> {
    if (!this.generations) throw new OrreryError("NOT_SUPPORTED", "configuration generations are unavailable");
    const config = await this.read("config");
    return this.generations.status(configurationValue(config), config.revision);
  }

  async get(authorize?: () => Promise<void>, flatSchema = true): Promise<ConfigGetResult> {
    await authorize?.();
    const config = await this.read("config");
    const permissions = await this.read("permissions");
    await authorize?.();
    const capabilities = effectiveCapabilities(
      this.generations ? this.generations.effectiveConfig() : configurationValue(config),
    );
    return {
      config,
      permissions,
      // Only a client older than the form schema reads the flat one (#1367); it never asks to skip it.
      ...(flatSchema ? { schema: describeConfigSchema() } : {}),
      formSchema: describeConfigFormSchema(),
      effective: this.effective(
        this.generations ? { ...config, parsed: this.generations.effectiveConfig() } : config,
        permissions,
      ),
      ...(capabilities === undefined ? {} : { capabilities }),
      ...(this.generations ? { generation: this.generations.status(configurationValue(config), config.revision) } : {}),
      asOf: this.clock.isoNow(),
    };
  }

  /**
   * `config.set`: write one document, or say why it cannot be written.
   *
   * Saving changes only the document. Explicit apply validates and activates a generation
   * for future launches; existing runs retain their admitted choices. Sidecar edits remain
   * live at the next permission check. No save takes a run lease or appends a run event.
   *
   * **`CONFIG_STALE` is decided inside the write lock, not before it.** The revision compare
   * and the write used to be two unsynchronised steps, with a window between them wide enough
   * for the case ADR 0009 is about: a run answering "always" appends a grant to the sidecar
   * between an operator's `config.get` and their `config.set`, the compare sees the revision
   * it read, and the replace drops the grant. So each document now re-reads and re-hashes
   * under the lock its writer takes - `<configFile>.lock` via `withFileLock` for the YAML,
   * and the sidecar's own `link()` lock inside `replacePermissionPolicyFile`. The compare
   * before the lock stays, because it refuses the ordinary case sooner; it is no longer the
   * one that decides.
   */
  async set(
    params: ConfigSetParams,
    authorize?: () => Promise<void>,
    /**
     * The authority a change to judged (plain-language) rules needs as well (#701 review): the
     * same `permissions.grant` that `permissions.saveJudgedRule` asks for. Checked whenever the
     * write would change the judged rules on disk, at the start and again under the lock.
     */
    authorizeJudged?: () => Promise<void>,
  ): Promise<ConfigSetResult> {
    await authorize?.();
    if (params.validateOnly) {
      // Nothing is written, so there is nothing to serialise against: this reports what the
      // document would be, and a `CONFIG_STALE` here is advice rather than a verdict.
      const current = await this.read(params.document);
      await authorize?.();
      refuseIfStale(params, current);
      const text = this.nextText(current, params);
      const errors = await this.problems(params.document, text);
      await authorize?.();
      const parsed = safeParse(params.document, text);
      const capabilities =
        params.document === "config" && parsed !== undefined ? effectiveCapabilities(parsed ?? {}) : undefined;
      return {
        document: { ...current, exists: true, revision: hash(text), text, ...(parsed === undefined ? {} : { parsed }) },
        written: false,
        validation: { errors },
        ...(capabilities === undefined ? {} : { capabilities }),
        asOf: this.clock.isoNow(),
      };
    }

    const written =
      params.document === "config"
        ? await this.writeConfigFile(params, authorize, authorizeJudged)
        : await this.writeSidecarFile(params, authorize, authorizeJudged);
    this.publish(written);
    const config = params.document === "config" ? written : await this.read("config");
    await authorize?.();
    return {
      document: written,
      written: true,
      asOf: this.clock.isoNow(),
      ...(this.generations ? { generation: this.generations.status(configurationValue(config), config.revision) } : {}),
    };
  }

  /**
   * `permissions.saveJudgedRule` (protocol 2.12, #701): save a plain-language rule a person
   * wrote or accepted to the sidecar, through its own writer and under its own lock, like
   * every other sidecar write. The rule must belong to an agent the active configuration
   * declares: a rule for nobody would be saved and never consulted. The lifetime is stamped
   * on the daemon's clock, as `inputs.answer`'s is, so the client's clock never decides when
   * a rule ends. The authority check runs again under the lock and just before the rename.
   */
  async saveJudgedRule(
    params: PermissionsSaveJudgedRuleParams,
    authorize?: () => Promise<void>,
  ): Promise<PermissionsSaveJudgedRuleResult> {
    await authorize?.();
    const config = await this.read("config");
    const active = OrreryConfigSchema.safeParse(
      this.generations ? this.generations.effectiveConfig() : configurationValue(config),
    );
    if (!active.success)
      throw new OrreryError("CONFIG_INVALID", "the configuration does not parse: fix it before saving a rule");
    if (!active.data.agents.some((agent) => agent.id === params.agentId))
      throw new OrreryError("AGENT_NOT_FOUND", `no agent '${params.agentId}' in the active configuration`, {
        agentId: params.agentId,
      });
    const at = this.clock.now();
    const saved = await saveJudgedRule({
      file: this.permissionsFile,
      agentId: params.agentId,
      match: params.match,
      criterion: params.criterion,
      ...(params.durationMs === undefined ? {} : { expiresAt: new Date(at + params.durationMs).toISOString() }),
      // One instant stamps `addedAt` and the expiry, so the rule lasts exactly what was chosen.
      now: () => new Date(at),
      ...(authorize ? { authorize } : {}),
    });
    if (saved.outcome !== "already-present") await this.announce("permissions");
    return {
      agentId: saved.agentId,
      ruleId: saved.ruleId,
      outcome: saved.outcome,
      ...(saved.rule.expiresAt === undefined ? {} : { expiresAt: saved.rule.expiresAt }),
      asOf: this.clock.isoNow(),
    };
  }

  get canApply(): boolean {
    return this.generations !== undefined;
  }

  /** Explicit manual refresh: reads current file bytes and all candidate assets under the writer lock. */
  async apply(params: ConfigApplyParams, authorize?: () => Promise<void>): Promise<ConfigApplyResult> {
    await authorize?.();
    await mkdir(dirname(this.configFile), { recursive: true });
    return withFileLock(`${this.configFile}.lock`, () => this.applyLocked(params, authorize), CONFIG_FILE_LOCK);
  }

  /** Template publication holds the same lock across catalog verification and generation activation. */
  private async applyLocked(params: ConfigApplyParams, catalogCheck?: () => Promise<void>): Promise<ConfigApplyResult> {
    await catalogCheck?.();
    const generations = this.generations;
    if (!generations) throw new OrreryError("NOT_SUPPORTED", "configuration activation is not wired");
    const current = await this.read("config");
    await catalogCheck?.();
    if (current.revision !== params.expectedRevision)
      throw new ProtocolFault("CONFIG_STALE", "saved configuration changed; refresh before applying");
    const recheck = async () => {
      const latest = await this.read("config");
      await catalogCheck?.();
      if (latest.revision !== params.expectedRevision)
        throw new ProtocolFault("CONFIG_STALE", "saved configuration changed; refresh before applying");
    };
    await recheck();
    return generations.apply(
      configurationValue(current),
      current.revision,
      params.expectedGeneration,
      params.validateOnly ?? false,
      recheck,
    );
  }

  /**
   * `orrery.config.yaml`, under `<configFile>.lock`.
   *
   * `withFileLock` is the store's, and the daemon already depends on `@orrery/store` for the
   * stores it serves. The layering rule ADR 0009 states is about `@orrery/agents`, which sits
   * to the *right* of `store` and so writes the sidecar with its own `link()` idiom; nothing
   * stops the daemon reusing the fuller version. Everything between the read and the rename
   * happens in here: patching a YAML document is read-modify-write, and a compare made
   * outside the lock is a compare of bytes that may not be the ones being replaced.
   */
  private async writeConfigFile(
    params: ConfigSetParams,
    authorize?: () => Promise<void>,
    authorizeJudged?: () => Promise<void>,
  ): Promise<ConfigDocumentView> {
    const path = this.pathOf("config");
    await mkdir(dirname(path), { recursive: true });
    return withFileLock(
      `${path}.lock`,
      async (stillHeld) => {
        await authorize?.();
        const current = await this.read("config");
        await authorize?.();
        refuseIfStale(params, current);
        const text = this.nextConfigText(current, params);
        const errors = await this.problems("config", text);
        if (errors.length)
          throw new OrreryError("CONFIG_INVALID", `${path}: ${errors[0]?.message ?? "invalid"}`, { errors });
        // The commit fence (#701 review), run now and again just before the rename: this writer
        // still holds the lock, the file is still the bytes this edit was made against, and the
        // authority is decided by what those bytes and the new ones say about judged rules. A
        // writer that lost its lock, or a file that moved, fails closed rather than overwriting.
        const commit = async (): Promise<void> => {
          await stillHeld();
          const onDisk = await this.read("config");
          if (onDisk.revision !== current.revision)
            throw new ProtocolFault(
              "CONFIG_STALE",
              `${path} has changed since you read it: write again against the current revision`,
              { document: "config", expectedRevision: current.revision, actualRevision: onDisk.revision },
            );
          await (changesJudgedRules("config", onDisk, text) ? (authorizeJudged ?? authorize) : authorize)?.();
        };
        await commit();
        await writeAtomically(path, text, commit);
        return this.read("config");
      },
      CONFIG_FILE_LOCK,
    );
  }

  /**
   * `orrery.permissions.json`, through the sidecar's own writer and under the sidecar's own
   * lock - a `link()` lock is only a lock if every writer takes it, and `recordAlwaysDecision`
   * takes that one. `expectedRevision` travels with the document so that the compare happens
   * in there, beside the write, rather than out here where a grant can land between the two.
   */
  private async writeSidecarFile(
    params: ConfigSetParams,
    authorize?: () => Promise<void>,
    authorizeJudged?: () => Promise<void>,
  ): Promise<ConfigDocumentView> {
    const current = await this.read("permissions");
    await authorize?.();
    refuseIfStale(params, current);
    const text = this.nextSidecarText(current, params);
    const errors = this.validate("permissions", text);
    if (errors.length)
      throw new OrreryError("CONFIG_INVALID", `${current.path}: ${errors[0]?.message ?? "invalid"}`, { errors });
    const judged = authorizeJudged ?? authorize;
    // Refused early when the edit as read changes judged rules; decided again under the lock.
    if (changesJudgedRules("permissions", current, text)) await judged?.();
    // Under the sidecar's lock, the writer calls this before the compare and again before the
    // rename: the file read here is the one being replaced, whatever revision the edit quoted.
    const commit =
      authorize &&
      (async () => {
        const onDisk = await this.read("permissions");
        await (changesJudgedRules("permissions", onDisk, text) ? judged : authorize)?.();
      });
    try {
      await replacePermissionPolicyFile(current.path, JSON.parse(text), {
        expectedRevision: params.expectedRevision,
        authorize: commit,
      });
    } catch (e) {
      // The writer's stable code, in the wire's words. `details` already carries both hashes.
      if (isOrreryError(e, "CONFIG_STALE"))
        throw new ProtocolFault("CONFIG_STALE", e.message, { document: "permissions", ...(e.details ?? {}) });
      throw e;
    }
    return this.read("permissions");
  }

  /** The bytes `params` asks for, whichever document it names. */
  private nextText(current: ConfigDocumentView, params: ConfigSetParams): string {
    return params.document === "config" ? this.nextConfigText(current, params) : this.nextSidecarText(current, params);
  }

  // ------------------------------------------------------------------ pieces

  /** One document as it is on disk. A file that is not there is `exists: false`, not an error. */
  async read(document: ConfigDocument): Promise<ConfigDocumentView> {
    const path = this.pathOf(document);
    let text: string | undefined;
    try {
      text = await readFile(path, "utf8");
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw e;
    }
    if (text === undefined) return { document, path, exists: false, revision: "", text: "" };
    const parsed = safeParse(document, text);
    return { document, path, exists: true, revision: hash(text), text, ...(parsed === undefined ? {} : { parsed }) };
  }

  private publish(view: ConfigDocumentView): void {
    const change: ConfigChange = {
      document: view.document,
      revision: view.revision,
      path: view.path,
      ...(this.generations ? { kind: "saved" as const } : {}),
      at: this.clock.isoNow(),
    };
    for (const listener of this.listeners) listener(change);
  }

  /**
   * The new bytes of `orrery.config.yaml`.
   *
   * `text` is stored as sent. `patch` edits the parsed `Document`, which is the whole reason
   * the `yaml` package is used here rather than `parse`/`stringify`: `setIn` rewrites one
   * node and leaves every comment, every blank line and every quoting choice in the file
   * alone. A workspace with no config file yet has no comments to preserve, so a patch there
   * starts from an empty mapping and is stringified normally.
   */
  private nextConfigText(current: ConfigDocumentView, params: ConfigSetParams): string {
    if (params.text !== undefined) return params.text;
    if (params.edits !== undefined) return lowerConfigEdits(current.text, params.edits);
    const patch = params.patch ?? [];
    if (!current.exists || current.text.trim() === "") {
      const out: Record<string, unknown> = {};
      for (const entry of patch) setInPlain(out, splitPath(entry.path), entry.value);
      return stringifyYaml(out);
    }
    const doc = parseDocument(current.text);
    for (const entry of patch) {
      const path = splitPath(entry.path);
      if (entry.value === undefined) doc.deleteIn(path);
      else {
        refuseListGap(doc, path);
        doc.setIn(path, entry.value);
      }
    }
    return doc.toString();
  }

  /**
   * The new bytes of the sidecar. Both modes end up as a plain object that
   * `replacePermissionPolicyFile` serialises; this produces the JSON that will be validated,
   * and the writer canonicalises it.
   */
  private nextSidecarText(current: ConfigDocumentView, params: ConfigSetParams): string {
    if (params.text !== undefined) return params.text;
    const base: unknown = current.exists && current.text.trim() !== "" ? safeParse("permissions", current.text) : {};
    const out = typeof base === "object" && base !== null ? structuredClone(base as Record<string, unknown>) : {};
    for (const entry of params.patch ?? []) setInPlain(out, splitPath(entry.path), entry.value);
    return `${JSON.stringify(out, null, 2)}\n`;
  }

  /**
   * `validate`, then for a configuration that waits for a restart whether a daemon could start with it (#2603). A
   * saved one that cannot leaves no daemon to correct it in Settings with.
   */
  private async problems(document: ConfigDocument, text: string): Promise<ConfigValidationError[]> {
    const errors = this.validate(document, text);
    if (document !== "config" || errors.length || !this.generations?.restartProblem) return errors;
    const problem = await this.generations.restartProblem(parseYaml(text) ?? {});
    return problem ? [problem] : [];
  }

  /** Schema-check the prospective text, as `{ path, message }` a form can place per field. */
  private validate(document: ConfigDocument, text: string): ConfigValidationError[] {
    let raw: unknown;
    try {
      raw = document === "config" ? parseYaml(text) : JSON.parse(text === "" ? "{}" : text);
    } catch (e) {
      // A syntax error has no field to sit on, so it is reported at the root; a form shows
      // it above the fields rather than beside one of them.
      return [{ path: "", message: (e as Error).message }];
    }
    const schema = document === "config" ? OrreryConfigSchema : WritablePermissionPolicyFileSchema;
    const parsed = schema.safeParse(raw ?? {});
    if (!parsed.success) return validationErrors(parsed.error);
    return document === "config" ? configReferenceErrors(OrreryConfigSchema.parse(raw ?? {})) : [];
  }

  /**
   * The permission policy each configured agent is actually evaluated under, in evaluation
   * order, with each rule labelled by the document it came from.
   *
   * The order is `effectivePermissionPolicy`'s and nothing else's - configured rules first,
   * then the sidecar's, then `DEFAULT_PERMISSION_POLICY`'s *when they apply*, first match wins
   * (ADR 0009 as corrected by #140). It is computed there rather than here, and here rather
   * than in the app, for the same reason each time: a second implementation of the layering is
   * a second answer to "why was this allowed", and the two drift.
   *
   * The third layer is the reason `source` has a `default` case. Until #140 the defaults were
   * folded into the parsed config, so `configured` counted them and every one of them was
   * reported as something the operator had written into `orrery.config.yaml`. An agent whose
   * config sets `default:` has no third layer at all, and `sidecarEnd` is then the end of the
   * list - which is why this counts rather than assuming. What it counts is the sidecar rules
   * that are evaluated: a wildcard `allow` is ignored by `permissionOverlayFor` (C4-01), so
   * it is left out here too, or every later rule would be paired with the wrong provenance.
   * A rule whose `expiresAt` has passed is left out for the same reason, and because it is no
   * longer part of what is evaluated (#702).
   */
  private effective(config: ConfigDocumentView, permissions: ConfigDocumentView): ConfigEffectivePolicy {
    const parsed = OrreryConfigSchema.safeParse(config.parsed ?? {});
    if (!parsed.success) return { agents: {} };
    const sidecar = WritablePermissionPolicyFileSchema.safeParse(permissions.parsed ?? {});
    const doc: PermissionPolicyFile = sidecar.success
      ? { version: sidecar.data.version, agents: sidecar.data.agents }
      : { version: 1, agents: {} };
    // Made into an object at the end: an agent may be called `__proto__`, and setting that is no entry.
    const agents = new Map<string, ConfigEffectivePolicy["agents"][string]>();
    // One instant for both lists, so an expiring rule cannot be in one and not the other (#702).
    const now = this.clock.now();
    for (const agent of parsed.data.agents) {
      // Saved judged rules are not typed rules either (#701): the overlay leaves them out.
      const recorded = (doc.agents[agent.id]?.rules ?? []).filter(
        (rule): rule is RecordedPermissionRule =>
          !isSidecarJudgedRule(rule) && !isWildcardPermissionRule(rule) && !permissionRuleExpired(rule, now),
      );
      const layered = effectivePermissionPolicy(agent.permissions, permissionOverlayFor(doc, agent.id, undefined, now));
      // Judged rules are not in `layered.rules` (#702), so only typed ones are counted here.
      const configured = agent.permissions.rules.filter((rule) => !isJudgedPermissionRule(rule)).length;
      const sidecarEnd = configured + recorded.length;
      const rules: EffectivePermissionRule[] = layered.rules.map((rule, i) => {
        if (i < configured) return { ...rule, source: "config" };
        if (i >= sidecarEnd) return { ...rule, source: "default" };
        const provenance = recorded[i - configured];
        return {
          ...rule,
          source: "permissions",
          ...(provenance?.addedAt ? { addedAt: provenance.addedAt } : {}),
          ...(provenance?.grantedFor ? { grantedFor: provenance.grantedFor } : {}),
          ...(provenance?.expiresAt ? { expiresAt: provenance.expiresAt } : {}),
        };
      });
      // The plain-language rules (#701), apart from the typed ones and named as the judged
      // lane names them: `config:N` and `sidecar:N` by their index as written, typed rules
      // counted. A saved one whose lifetime has run out is left out, as the lane leaves it out.
      const judged: EffectiveJudgedRule[] = [];
      agent.permissions.rules.forEach((rule, index) => {
        if (isJudgedPermissionRule(rule))
          judged.push({
            ruleId: `config:${index}`,
            source: "config",
            match: definedOnly(rule.match),
            criterion: rule.judge.criterion,
            ...(rule.mcp ? { mcp: rule.mcp } : {}),
            ...(rule.network ? { network: rule.network } : {}),
            ...(rule.advice ? { advice: rule.advice } : {}),
          });
      });
      (doc.agents[agent.id]?.rules ?? []).forEach((rule, index) => {
        if (!isSidecarJudgedRule(rule) || permissionRuleExpired(rule, now)) return;
        judged.push({
          ruleId: `sidecar:${index}`,
          source: "permissions",
          match: definedOnly(rule.match),
          criterion: rule.judge.criterion,
          ...(rule.addedAt ? { addedAt: rule.addedAt } : {}),
          ...(rule.expiresAt ? { expiresAt: rule.expiresAt } : {}),
        });
      });
      agents.set(agent.id, { default: layered.default, rules, ...(judged.length > 0 ? { judged } : {}) });
    }
    return { agents: Object.fromEntries(agents) };
  }
}

/* ------------------------------ plain helpers ------------------------------ */

/** A match without the keys it leaves unset, so the wire carries no `undefined`. */
function definedOnly<T extends object>(match: T): T {
  return Object.fromEntries(Object.entries(match).filter(([, value]) => value !== undefined)) as T;
}

/**
 * Refuse an edit made against a revision the file no longer has.
 *
 * Called twice per write: once before the lock, where it is a cheap refusal with a message
 * that distinguishes "changed" from "exists now and did not", and once inside it, where it is
 * the one that decides. Outside the lock it can be wrong in only one direction - it can miss
 * a change that lands a moment later, which the in-lock compare then catches.
 */
function refuseIfStale(params: ConfigSetParams, current: ConfigDocumentView): void {
  if (params.expectedRevision === current.revision) return;
  throw new ProtocolFault(
    "CONFIG_STALE",
    current.exists
      ? `${current.path} has changed since you read it: write again against the current revision`
      : `${current.path} exists now and did not when you read it: write again against the current revision`,
    { document: params.document, expectedRevision: params.expectedRevision, actualRevision: current.revision },
  );
}

function hash(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

/** `parsed` is best-effort: a file that does not parse still has `text`, which is what an editor shows. */
/**
 * The judged (plain-language) rules a document gives Orrery, for comparison (#701 review):
 * the rules the authoritative reader accepts, each agent's in order, as that reader parses them -
 * `PermissionPolicyFileSchema` for the sidecar, `OrreryConfigSchema` for the config. A document the
 * reader refuses gives no judged rules at all, whatever rows its text holds, so repairing one
 * into a readable document that has judged rules is a change to them.
 */
function judgedRules(document: ConfigDocument, text: string | undefined): unknown {
  if (text === undefined || text.trim() === "") return [];
  const raw = safeParse(document, text);
  if (raw === undefined) return [];
  let entries: [string, readonly unknown[]][];
  if (document === "permissions") {
    const parsed = PermissionPolicyFileSchema.safeParse(raw ?? {});
    if (!parsed.success) return [];
    entries = Object.entries(parsed.data.agents).map(([id, agent]) => [id, agent.rules.filter(isSidecarJudgedRule)]);
  } else {
    const parsed = OrreryConfigSchema.safeParse(raw ?? {});
    if (!parsed.success) return [];
    entries = parsed.data.agents.map((agent) => [
      agent.id,
      (agent.permissions?.rules ?? []).filter(isJudgedPermissionRule),
    ]);
    // The judge's own settings too (#701 activation review): its opt-in (`enabled`), provider, key and kinds
    // decide whether these rules decide anything, so changing them takes the same authority.
    const settings = parsed.data.review?.plainRules;
    if (settings !== undefined)
      return {
        settings,
        rules: entries.filter(([, rules]) => rules.length > 0).map(([id, rules]) => ({ id, rules })),
      };
  }
  return entries.filter(([, rules]) => rules.length > 0).map(([id, rules]) => ({ id, rules }));
}

/**
 * Whether writing `next` over `current` changes the judged rules Orrery reads (an add, edit, removal or move) or, in the
 * config, the judge's settings under `review.plainRules` (#701). Compared as values as well as text: JSON
 * writes YAML's `.inf` and `.nan` as `null`, and a judge reads a `null` limit as its default. The text also
 * notices a change in the order of keys.
 */
function changesJudgedRules(document: ConfigDocument, current: ConfigDocumentView, next: string): boolean {
  const before = judgedRules(document, current.exists ? current.text : undefined);
  const after = judgedRules(document, next);
  return JSON.stringify(before) !== JSON.stringify(after) || !isDeepStrictEqual(before, after);
}

function safeParse(document: ConfigDocument, text: string): unknown {
  try {
    return document === "config" ? parseYaml(text) : JSON.parse(text === "" ? "{}" : text);
  } catch {
    return undefined;
  }
}

/**
 * `hosts[1].transport` or `hosts.1.transport` into `["hosts", 1, "transport"]`. Both
 * spellings are accepted because the schema description writes `hosts[]` and a form that
 * substitutes an index will produce either. A segment that names an object's prototype is
 * refused: following one would write into every object in the process.
 */
export function splitPath(path: string): (string | number)[] {
  const out: (string | number)[] = [];
  for (const segment of path.replace(/\[(\d+)\]/g, ".$1").split(".")) {
    if (segment === "") continue;
    out.push(/^\d+$/.test(segment) ? Number(segment) : segment);
  }
  if (out.length === 0 || out.some((segment) => UNSAFE_KEYS.has(String(segment)))) throw notAFieldPath(path);
  return out;
}

const UNSAFE_KEYS: ReadonlySet<string> = new Set(["__proto__", "prototype", "constructor"]);

function notAFieldPath(path: string): OrreryError {
  return new OrreryError("CONFIG_INVALID", `'${path}' is not a field path`, { path });
}

/**
 * A list takes an index it has, or the next one. Anything further would have to be filled in
 * between, so one short path could ask for a list of any size.
 */
function assertListKey(path: (string | number)[], at: number, length: number): void {
  const key = path[at];
  if (typeof key !== "number") throw notAFieldPath(dottedPath(path));
  if (key > length)
    throw new OrreryError(
      "CONFIG_INVALID",
      `'${dottedPath(path)}' skips list entries: the next free index there is ${length}`,
      { path: dottedPath(path) },
    );
}

/** `assertListKey` for every list `path` goes through in a YAML document, or would make there. */
function refuseListGap(doc: Document, path: (string | number)[]): void {
  path.forEach((key, at) => {
    const parent = at === 0 ? doc.contents : doc.getIn(path.slice(0, at), true);
    if (isSeq(parent)) assertListKey(path, at, parent.items.length);
    else if (typeof key === "number" && !isMap(parent)) assertListKey(path, at, 0);
  });
}

/** `setIn`/`deleteIn` for a plain object, for the two cases with no YAML document to edit. */
function setInPlain(target: Record<string, unknown>, path: (string | number)[], value: unknown): void {
  let node: Record<string, unknown> = target;
  for (let i = 0; i < path.length; i += 1) {
    const key = String(path[i]);
    if (Array.isArray(node)) assertListKey(path, i, node.length);
    if (i === path.length - 1) {
      if (value === undefined) delete node[key];
      else node[key] = value;
      return;
    }
    // Own members only: a name every object inherits is not a field of this one.
    const next = Object.hasOwn(node, key) ? node[key] : undefined;
    if (typeof next !== "object" || next === null) node[key] = typeof path[i + 1] === "number" ? [] : {};
    node = node[key] as Record<string, unknown>;
  }
}

/** tmp + rename, so a reader never sees half a config file. */
async function writeAtomically(file: string, text: string, authorize?: () => Promise<void>): Promise<void> {
  const tmp = await writeBeside(file, text);
  try {
    await authorize?.();
    await rename(tmp, file);
  } finally {
    await rm(tmp, { force: true });
  }
}

/** YAML null/empty documents use schema defaults; syntax failures keep undefined and fail validation. */
function configurationValue(view: ConfigDocumentView): unknown {
  return !view.exists || view.parsed === null ? {} : view.parsed;
}
