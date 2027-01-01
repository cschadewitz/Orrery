/**
 * Writing suites for a person (#2476, protocol 2.177; incubating flag `evals`). `EvalsService` runs
 * what these files say; this reads one as it was written, checks a draft of it, and saves it.
 *
 * A save is made under the configuration's own writer lock, against the bytes the person read. A
 * suite that is well formed is saved whatever else is wrong with it, because half of a suite is
 * worth keeping, with one exception: a value for a protected input never reaches the file.
 */
import { lstat, mkdir, readFile, readdir, realpath } from "node:fs/promises";
import { join, resolve } from "node:path";
import {
  evalCaseFromRun,
  evalOffersOf,
  evalProtectedVars,
  EvalCaseSchema,
  EvalGraderSchema,
  EvalSuiteSchema,
  OrreryError,
  redactWorkflowInputSchema,
  sha256,
  type EvalSuite,
  type ValidationIssue,
  type WorkflowDefinition,
} from "@orrery/core";
import {
  EVALS_DOCUMENT_MAX_BYTES,
  EVALS_PROBLEMS_MAX,
  type EvalSuiteDocument,
  type EvalWorkflowOffer,
  type EvalsCasesFromRunParams,
  type EvalsCasesFromRunResult,
  type EvalsSuitesCheckParams,
  type EvalsSuitesCheckResult,
  type EvalsSuitesChoicesResult,
  type EvalsSuitesGetResult,
  type EvalsSuitesSaveParams,
  type EvalsSuitesSaveResult,
} from "@orrery/protocol";
import { atomicSource } from "../template-authoring.js";
import { suiteWorkflows, type EvalsCaller, type Workflows } from "./access.js";
import { newSuiteText, readSuiteDocument, rewriteSuiteText } from "./document.js";
import type { EvalsService, EvalsSource } from "./service.js";
import { canCompare, suiteView } from "./views.js";

const FOLDER = "evals";

const invalid = (message: string, reason: string, issues: ValidationIssue[] = [{ path: "", message }]) =>
  new OrreryError("EVAL_INVALID", message, { issues, reason });
const stale = (message: string) => new OrreryError("REVISION_STALE", message);
const revisionOf = (text: string): string => `sha256:${sha256(text)}`;
const stemOf = (file: string): string => file.replace(/\.[^.]+$/, "");
const codeOf = (error: unknown): string | undefined => (error as NodeJS.ErrnoException).code;

const asObject = (value: unknown): Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
const asList = (value: unknown): unknown[] => (Array.isArray(value) ? value : []);
const asText = (value: unknown): string | undefined => (typeof value === "string" && value !== "" ? value : undefined);

/** The suite's problems of form. One about something not filled in yet says so, and not how a schema puts it. */
function formProblems(document: EvalSuiteDocument): { suite: EvalSuite } | { issues: ValidationIssue[] } {
  const parsed = EvalSuiteSchema.safeParse(document);
  if (parsed.success) return { suite: parsed.data };
  const at = (path: PropertyKey[]): unknown =>
    path.reduce<unknown>(
      (value, key) =>
        typeof value === "object" && value !== null ? (value as Record<PropertyKey, unknown>)[key] : undefined,
      document,
    );
  const empty = (value: unknown) => value === undefined || value === "" || (Array.isArray(value) && value.length === 0);
  return {
    issues: parsed.error.issues.map((issue) => ({
      path: issue.path.join("."),
      message: issue.code !== "custom" && empty(at(issue.path)) ? "is needed" : issue.message,
    })),
  };
}

interface Named {
  id: string;
  version?: string | undefined;
}

/** The workflows a document names, read as far as it goes: the target's, then the variants'. */
function workflowsNamed(document: EvalSuiteDocument): Named[] {
  const target = asObject(document["target"]);
  const variants = asList(document["variants"]).map((variant) => asObject(asObject(variant)["workflow"]));
  const named = [[target["workflow"], target["version"]], ...variants.map((w) => [w["id"], w["version"]])];
  return named.flatMap(([id, version]) => {
    const known = asText(id);
    return known === undefined ? [] : [{ id: known, version: asText(version) }];
  });
}

/** What the document would run, for the caller's scope. A prompt's workflow is one no scope names. */
const scopeOf = (document: EvalSuiteDocument): Workflows =>
  asObject(document["target"])["template"] === undefined ? workflowsNamed(document).map(({ id }) => id) : undefined;

export interface EvalSuitesHost {
  /** Run `command` as the only writer of the configuration's files. */
  exclusive<T>(command: () => Promise<T>): Promise<T>;
}

export class EvalSuitesService {
  constructor(
    private readonly source: Pick<EvalsSource, "orchestrator" | "configDir">,
    private readonly evals: EvalsService,
    private readonly host: EvalSuitesHost,
  ) {}

  async get(file: string, caller: EvalsCaller): Promise<EvalsSuitesGetResult> {
    this.authorize(caller);
    const text = await this.read(file);
    const document = text === undefined ? undefined : readSuiteDocument(text, file);
    if (text === undefined || !this.sees(document, caller)) throw this.missing(file);
    if (document === undefined)
      throw invalid(`${file} cannot be read as a suite. Put it right in an editor first`, "unreadable");
    await this.refuseProtected(
      document,
      `${file} holds a value for a protected input, so it is not shown. Take it out in an editor first`,
    );
    return { file, revision: revisionOf(text), document };
  }

  choices(caller: EvalsCaller): EvalsSuitesChoicesResult {
    this.authorize(caller);
    const { workflows, agents, templates } = this.evals.material();
    const packs = templates.packs();
    const listed = agents.listAgents();
    const known = <T>(values: T[]) => [...new Set(values)].sort();
    return {
      workflows: workflows
        .list()
        .filter(({ id }) => caller.reads([id], caller.actor.principalId))
        .map(({ id, name }) => ({ id, name }))
        .sort((a, b) => (a.id < b.id ? -1 : 1)),
      // `<pack>/<id>` is that pack's copy of a prompt there also is without it.
      templates: known(templates.list().map(({ id }) => id)).filter(
        (id) => !packs.some((pack) => id.startsWith(`${pack}/`) && templates.has(id.slice(pack.length + 1))),
      ),
      packs: known(packs),
      agents: listed.map(({ id, defaultModel }) => ({
        id,
        ...(defaultModel === undefined ? {} : { model: defaultModel }),
      })),
      roles: known([...Object.keys(agents.listRoles()), ...listed.flatMap(({ roles }) => roles ?? [])]),
    };
  }

  async check({ document, file }: EvalsSuitesCheckParams, caller: EvalsCaller): Promise<EvalsSuitesCheckResult> {
    this.authorize(caller);
    this.bounded(document);
    const workflows = await this.offers(document, caller);
    const form = formProblems(document);
    let problems: ValidationIssue[];
    let warnings: ValidationIssue[] = [];
    if ("issues" in form) problems = form.issues;
    else ({ errors: problems, warnings } = (await this.evals.checker([form.suite]))(form.suite));
    const clash = await this.idProblem(document, file);
    if (clash) problems = [clash, ...problems];
    const shown = (issues: ValidationIssue[]) =>
      issues.slice(0, EVALS_PROBLEMS_MAX).map(({ path, message }) => ({ path, message }));
    return {
      savable: "suite" in form && clash === undefined,
      problems: shown(problems),
      warnings: shown(warnings),
      omittedProblems: [problems, warnings].reduce((n, i) => n + Math.max(0, i.length - EVALS_PROBLEMS_MAX), 0),
      ...("suite" in form ? { canCompare: canCompare(form.suite) } : {}),
      workflows,
    };
  }

  async save(params: EvalsSuitesSaveParams, caller: EvalsCaller): Promise<EvalsSuitesSaveResult> {
    const { file, expectedRevision, document } = params;
    this.authorize(caller);
    this.bounded(document);
    const form = formProblems(document);
    if ("issues" in form) throw invalid("this is not a whole suite yet, so it was not saved", "format", form.issues);
    const { suite } = form;
    if (!caller.reads(suiteWorkflows(suite), caller.actor.principalId))
      throw invalid("the suite names a workflow you may not see, or may not exist", "workflow");
    return this.host.exclusive(async () => {
      const text = await this.read(file);
      if (expectedRevision === null) {
        // Whatever id was sent and whoever sent it: a new suite never takes the place of a file.
        if (text !== undefined) {
          const issue = { path: "id", message: `"${stemOf(file)}" is already used by ${file}` };
          throw invalid(`the id ${issue.message}`, "id", [issue]);
        }
      } else {
        if (text === undefined) throw stale(`${file} is no longer there. Nothing was saved`);
        if (!this.sees(readSuiteDocument(text, file), caller)) throw this.missing(file);
        if (revisionOf(text) !== expectedRevision)
          throw stale(`${file} was changed after this was read. Nothing was saved`);
      }
      // The id is the file's name, on a new file too, and no other file's: two with one id both stop running.
      const clash = await this.idProblem(document, file);
      if (clash) throw invalid(`the id ${clash.message}`, "id", [clash]);
      await this.refuseProtected(
        document,
        "a protected input's value cannot be written in a suite, so nothing was saved",
      );
      const next = text === undefined ? newSuiteText(document, file) : rewriteSuiteText(text, file, document);
      if (Buffer.byteLength(next) > EVALS_DOCUMENT_MAX_BYTES) throw this.tooLarge();
      // The last look at the caller's authority, with nothing awaited between it and the write but the file itself.
      this.authorize(caller);
      if (next !== text) await this.write(file, next, text);
      const checked = await this.evals.checker([suite]);
      return {
        file,
        revision: revisionOf(next),
        document: readSuiteDocument(next, file)!,
        view: suiteView({ file: join(this.folder, file), suite }, checked),
      };
    });
  }

  async caseFromRun(params: EvalsCasesFromRunParams, caller: EvalsCaller): Promise<EvalsCasesFromRunResult> {
    caller.requirePerson();
    if (params.document) this.bounded(params.document);
    const { orchestrator } = this.source;
    const events = await orchestrator.events(params.runId);
    const [created] = events;
    if (created?.type !== "run.created")
      throw new OrreryError("RUN_NOT_FOUND", "run not found", { runId: params.runId });
    const { workflowId, workflowVersion, workflowStored } = created.payload;
    const definition = await orchestrator.definitionFor(workflowId, workflowVersion, workflowStored === true);
    const suite = params.document && looseSuite(params.document);
    const made = evalCaseFromRun({ events, definition, ...(suite ? { suite } : {}) });
    const { answers: _answers, vars, graders, ...rest } = made.case;
    return {
      case: {
        ...rest,
        ...(Object.keys(vars).length ? { vars } : {}),
        ...(graders.length ? { graders } : {}),
      },
      workflow: { id: workflowId, version: workflowVersion },
      missing: made.missing.map(({ name, message }) => ({ name, message })),
      notes: made.notes,
    };
  }

  // ----------------------------------------------------------------- helpers

  private authorize(caller: EvalsCaller): void {
    caller.requirePerson();
    caller.requirePermissions("config.write", "config.read");
  }

  private sees(document: EvalSuiteDocument | undefined, caller: EvalsCaller): boolean {
    const workflows = document && scopeOf(document);
    return workflows?.length ? caller.reads(workflows, caller.actor.principalId) : caller.readsAll;
  }

  private get folder(): string {
    return join(resolve(this.source.configDir), FOLDER);
  }

  private missing = (file: string) => invalid(`there is no suite file ${file} in ${FOLDER}/`, "missing");
  private tooLarge = () =>
    invalid(`a suite over ${EVALS_DOCUMENT_MAX_BYTES / 1024} KB can only be edited by hand`, "too-large");

  private bounded(document: EvalSuiteDocument): void {
    if (Buffer.byteLength(JSON.stringify(document)) > EVALS_DOCUMENT_MAX_BYTES) throw this.tooLarge();
  }

  /** `evals/` itself: a real folder of the configuration's, and nothing a link leads to. */
  private async folderIsReal(): Promise<boolean> {
    const stat = await lstat(this.folder).catch((error: unknown) => {
      if (codeOf(error) === "ENOENT") return undefined;
      throw error;
    });
    if (stat === undefined) return false;
    if (!stat.isDirectory() || (await realpath(this.folder)) !== join(await realpath(this.source.configDir), FOLDER))
      throw invalid(
        `${FOLDER}/ is not a folder of this workspace itself, so its suites can only be edited by hand`,
        "folder",
      );
    return true;
  }

  private async read(file: string): Promise<string | undefined> {
    if (!(await this.folderIsReal())) return undefined;
    const path = join(this.folder, file);
    try {
      const stat = await lstat(path);
      if (!stat.isFile()) throw invalid(`${file} is a link or not a file, so it can only be edited by hand`, "file");
      if (stat.size > EVALS_DOCUMENT_MAX_BYTES) throw this.tooLarge();
      return await readFile(path, "utf8");
    } catch (error) {
      if (codeOf(error) === "ENOENT") return undefined;
      throw error;
    }
  }

  private async write(file: string, text: string, before: string | undefined): Promise<void> {
    if (!(await this.folderIsReal())) {
      await mkdir(this.folder);
      await this.folderIsReal();
    }
    // Not every editor takes the lock, so the bytes are looked at once more, as late as can be.
    if (before !== undefined && (await this.read(file)) !== before)
      throw stale(`${file} was changed while this was being saved. Nothing was saved`);
    try {
      await atomicSource(join(this.folder, file), text, before === undefined);
    } catch (error) {
      if (codeOf(error) === "EEXIST") throw stale(`${file} was made by someone else just now. Nothing was saved`);
      throw error;
    }
  }

  /** A suite's id is its file's name, and no other file's. */
  private async idProblem(document: EvalSuiteDocument, file: string | undefined): Promise<ValidationIssue | undefined> {
    const id = asText(document["id"]);
    if (id === undefined) return undefined;
    if (file !== undefined && stemOf(file) !== id)
      return { path: "id", message: `is "${id}", and has to be "${stemOf(file)}" like the file's name` };
    if (!(await this.folderIsReal())) return undefined;
    const others = (await readdir(this.folder)).filter(
      (name) => name !== file && /\.(?:yaml|yml|json)$/.test(name) && stemOf(name) === id,
    );
    return others.length ? { path: "id", message: `"${id}" is already used by ${others[0]!}` } : undefined;
  }

  private async refuseProtected(document: EvalSuiteDocument, message: string): Promise<void> {
    const named = workflowsNamed(document);
    const lookup = await this.evals.definitions(named);
    const definitions = named.flatMap(({ id, version }) => lookup(id, version) ?? []);
    const issues = asList(document["cases"]).flatMap((c, i) => {
      const vars = asObject(asObject(c)["vars"]);
      const names = new Set(definitions.flatMap((definition) => evalProtectedVars(definition, vars)));
      return [...names].map((name) => ({
        path: `cases.${i}.vars.${name}`,
        message: "is a protected input, so its value cannot be written in a suite",
      }));
    });
    if (issues.length) throw invalid(message, "protected", issues);
  }

  private async offers(document: EvalSuiteDocument, caller: EvalsCaller): Promise<EvalWorkflowOffer[]> {
    const named = workflowsNamed(document).filter(({ id }) => caller.reads([id], caller.actor.principalId));
    const lookup = await this.evals.definitions(named);
    const found = new Map<string, WorkflowDefinition>();
    for (const { id, version } of named) {
      const definition = lookup(id, version);
      if (definition) found.set(JSON.stringify([id, definition.version]), definition);
    }
    const { workflows, versions } = this.evals.material();
    return Promise.all(
      [...found.values()].map(async (definition) => {
        const { questions, artifacts, partial } = evalOffersOf(definition);
        const current = workflows.has(definition.id) ? [workflows.get(definition.id).version] : [];
        return {
          id: definition.id,
          version: definition.version,
          versions: [...new Set([...current, ...(await versions.versions(definition.id)).reverse()])],
          ...(definition.inputSchema ? { inputSchema: redactWorkflowInputSchema(definition.inputSchema) } : {}),
          questions: [...questions].map(([nodeId, sets]) => ({
            nodeId,
            // An answer goes to every question with the id, so it has to be an option of each.
            options: [...sets[0]!].filter((option) => sets.every((set) => set.has(option))),
          })),
          artifacts: [...artifacts],
          partial,
        };
      }),
    );
  }
}

/** What `evalCaseFromRun` asks of a suite, from a draft that may not be one yet. */
function looseSuite(document: EvalSuiteDocument): Pick<EvalSuite, "cases" | "graders" | "workspace"> {
  return {
    cases: asList(document["cases"]).flatMap((item) => EvalCaseSchema.safeParse(item).data ?? []),
    graders: asList(document["graders"]).flatMap((item) => EvalGraderSchema.safeParse(item).data ?? []),
    workspace: document["workspace"] === "shared" ? "shared" : "isolated",
  };
}
