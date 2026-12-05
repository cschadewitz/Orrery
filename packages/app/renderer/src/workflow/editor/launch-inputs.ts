/**
 * What Launch work asks for, as the workflow editor edits it (#1376): the workflow's typed
 * launch inputs (`inputSchema`), their informational `inputs` descriptions, and its `vars`.
 *
 * A plain module with a plain test. It reads the draft's document - the YAML parsed as
 * written - and builds the whole next value for one `setWorkflow` key, which the daemon merges
 * into the file so the comments beside inputs that did not change survive. A declaration keeps
 * every key the form has no control for (`enum`, `minLength`, `properties`, …): the form
 * changes name, type, required, default and help, and nothing else.
 *
 * The rules of the declaration language live in `@orrery/core`, which the renderer may not
 * import (ADR 0008). The checks here are the ones a field can make before anything is sent -
 * a duplicate name, a default that is not a number - and the daemon's validation is the rest,
 * named on the field it is about (`inputSchema.fields.<name>.default`).
 */
import { parse as parseYaml } from "yaml";
import type { DraftIssue, DraftOperation } from "@orrery/protocol";

/** The types a declaration may have, in the order the menu offers them. */
export const LAUNCH_INPUT_TYPES = ["string", "number", "integer", "boolean", "object", "array", "secret"] as const;
export type LaunchInputType = (typeof LAUNCH_INPUT_TYPES)[number];

export const UNKNOWN_POLICIES = ["allow", "warn", "reject"] as const;

export type Declaration = Record<string, unknown> & { type?: unknown };

export interface LaunchInput {
  name: string;
  declaration: Declaration;
}

export interface LaunchInputsModel {
  inputs: LaunchInput[];
  /** `inputSchema.unknown`, when written. */
  unknown?: string;
  /** Names with an `inputs` description and no declaration: shown, never asked for at launch. */
  describedOnly: { name: string; description: string }[];
  /** The `inputs` descriptions, as written. */
  descriptions: Record<string, string>;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);

/**
 * The workflow's launch inputs, or undefined when `inputSchema` or `inputs` has a shape the form
 * cannot show faithfully - it is then edited in the YAML, never rewritten from a guess.
 */
export function readLaunchInputs(workflow: { inputs?: unknown; inputSchema?: unknown }): LaunchInputsModel | undefined {
  const schema = workflow.inputSchema;
  if (
    schema !== undefined &&
    schema !== null &&
    (!isRecord(schema) || (schema.fields !== undefined && !isRecord(schema.fields)))
  )
    return undefined;
  const fields = isRecord(schema) && isRecord(schema.fields) ? schema.fields : {};
  if (Object.values(fields).some((declaration) => !isRecord(declaration))) return undefined;
  const raw = workflow.inputs;
  if (raw !== undefined && raw !== null && !isRecord(raw)) return undefined;
  const descriptions: Record<string, string> = {};
  for (const [name, description] of Object.entries(isRecord(raw) ? raw : {})) {
    if (typeof description !== "string") return undefined;
    descriptions[name] = description;
  }
  return {
    inputs: Object.entries(fields).map(([name, declaration]) => ({ name, declaration: declaration as Declaration })),
    ...(isRecord(schema) && typeof schema.unknown === "string" ? { unknown: schema.unknown } : {}),
    describedOnly: Object.entries(descriptions)
      .filter(([name]) => !Object.hasOwn(fields, name))
      .map(([name, description]) => ({ name, description })),
    descriptions,
  };
}

/** The `setWorkflow` that makes `inputs` the launch inputs, keeping the unknown-var policy. */
function writeSchema(model: LaunchInputsModel, inputs: readonly LaunchInput[]): DraftOperation {
  if (inputs.length === 0 && model.unknown === undefined) return { op: "setWorkflow", inputSchema: null };
  return {
    op: "setWorkflow",
    inputSchema: {
      fields: Object.fromEntries(inputs.map((input) => [input.name, input.declaration])),
      ...(model.unknown !== undefined ? { unknown: model.unknown } : {}),
    },
  };
}

/** `input-1`, `input-2`, … - the first name no input, description or variable has. */
export function freshInputName(model: LaunchInputsModel, taken: Iterable<string> = []): string {
  const used = new Set([...model.inputs.map((input) => input.name), ...Object.keys(model.descriptions), ...taken]);
  for (let n = 1; ; n += 1) if (!used.has(`input-${n}`)) return `input-${n}`;
}

export function addInput(
  model: LaunchInputsModel,
  name: string,
  declaration: Declaration = { type: "string" },
): DraftOperation[] {
  return [writeSchema(model, [...model.inputs, { name, declaration }])];
}

/** One input changed in place; a key set to `undefined` is removed. */
export function updateInput(model: LaunchInputsModel, name: string, change: Record<string, unknown>): DraftOperation[] {
  const inputs = model.inputs.map((input) => {
    if (input.name !== name) return input;
    const declaration: Declaration = { ...input.declaration };
    for (const [key, value] of Object.entries(change))
      if (value === undefined) delete declaration[key];
      else declaration[key] = value;
    return { name, declaration };
  });
  return [writeSchema(model, inputs)];
}

/**
 * An input's help: its declaration's `description`, which is what Launch work shows. A matching
 * `inputs` description is the older, informational spelling of the same thing, so it follows in
 * the same operation rather than going stale beside it.
 */
export function setHelp(model: LaunchInputsModel, name: string, help: string): DraftOperation[] {
  const [schema] = updateInput(model, name, { description: help === "" ? undefined : help });
  if (!Object.hasOwn(model.descriptions, name)) return [schema!];
  const descriptions = { ...model.descriptions };
  if (help === "") delete descriptions[name];
  else descriptions[name] = help;
  return [{ ...(schema as Extract<DraftOperation, { op: "setWorkflow" }>), inputs: descriptions }];
}

/** Why a new name cannot be used, or undefined when it can. */
export function nameProblem(
  names: readonly string[],
  from: string | undefined,
  to: string,
  what = "launch input",
): string | undefined {
  if (to.trim() === "") return `A ${what} needs a name.`;
  if (to !== to.trim()) return "A name cannot start or end with a space.";
  if (to.length > 128) return "A name is at most 128 characters.";
  if (to !== from && names.includes(to)) return `There is already a ${what} named '${to}'.`;
  return undefined;
}

/** Rename an input, its place in the list and its description kept. */
export function renameInput(model: LaunchInputsModel, from: string, to: string): DraftOperation[] {
  const inputs = model.inputs.map((input) =>
    input.name === from ? { name: to, declaration: input.declaration } : input,
  );
  const [schema] = [writeSchema(model, inputs)];
  if (!Object.hasOwn(model.descriptions, from)) return [schema];
  const descriptions = Object.fromEntries(
    Object.entries(model.descriptions).map(([name, text]) => [name === from ? to : name, text]),
  );
  return [{ ...(schema as Extract<DraftOperation, { op: "setWorkflow" }>), inputs: descriptions }];
}

/** Remove an input and its description; an empty schema goes, as a person would write it. */
export function removeInput(model: LaunchInputsModel, name: string): DraftOperation[] {
  const [schema] = [
    writeSchema(
      model,
      model.inputs.filter((input) => input.name !== name),
    ),
  ];
  if (!Object.hasOwn(model.descriptions, name)) return [schema];
  const descriptions = { ...model.descriptions };
  delete descriptions[name];
  return [
    {
      ...(schema as Extract<DraftOperation, { op: "setWorkflow" }>),
      inputs: Object.keys(descriptions).length ? descriptions : null,
    },
  ];
}

/** Turn a described-only name into a typed input Launch work asks for, its description its help. */
export function declareDescribed(model: LaunchInputsModel, name: string): DraftOperation[] {
  const description = model.descriptions[name];
  return addInput(model, name, { type: "string", ...(description ? { description } : {}) });
}

export function setUnknownPolicy(model: LaunchInputsModel, policy: string | undefined): DraftOperation[] {
  const next: LaunchInputsModel = { ...model };
  if (policy === undefined) delete next.unknown;
  else next.unknown = policy;
  return [writeSchema(next, model.inputs)];
}

/**
 * A default typed as text, as the value its type takes. `undefined` text (an empty box) removes
 * the default. A structured default is YAML. Nothing is coerced past what the box plainly says:
 * `3` in a string input is the string "3".
 */
export function parseDefault(type: unknown, text: string): { value: unknown } | { error: string } {
  if (text.trim() === "") return { value: undefined };
  switch (type) {
    case "number":
    case "integer": {
      const n = Number(text.trim());
      if (!Number.isFinite(n)) return { error: "Enter a number." };
      if (type === "integer" && !Number.isInteger(n)) return { error: "Enter a whole number." };
      return { value: n };
    }
    case "boolean":
      if (text.trim() === "true") return { value: true };
      if (text.trim() === "false") return { value: false };
      return { error: "Choose true or false." };
    case "object":
    case "array": {
      let value: unknown;
      try {
        value = parseYaml(text) as unknown;
      } catch (error) {
        return { error: `This is not valid YAML: ${(error as Error).message.split("\n")[0]}` };
      }
      if (type === "array" ? !Array.isArray(value) : !isRecord(value))
        return { error: type === "array" ? "Enter a list, as YAML." : "Enter a mapping, as YAML." };
      return { value };
    }
    default:
      return { value: text };
  }
}

/** A default as the box shows it. */
export function defaultText(value: unknown): string {
  if (value === undefined || value === null) return "";
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return `${value}`;
  return JSON.stringify(value) ?? "";
}

/**
 * The daemon's findings about one input, by the part of the form they belong to: `type`,
 * `required`, `default` and `description` go on those fields, the rest (a constraint the form
 * has no control for, or the declaration as a whole) under the input.
 */
export function inputIssues(
  issues: readonly DraftIssue[],
  name: string,
): { byField: Partial<Record<"type" | "required" | "default" | "description", DraftIssue>>; rest: DraftIssue[] } {
  const at = `inputSchema.fields.${name}`;
  const byField: Partial<Record<"type" | "required" | "default" | "description", DraftIssue>> = {};
  const rest: DraftIssue[] = [];
  for (const issue of issues) {
    if (issue.path !== at && !issue.path.startsWith(`${at}.`) && !issue.path.startsWith(`${at}[`)) continue;
    const field = issue.path.slice(at.length + 1).split(/[.[]/)[0];
    if ((field === "type" || field === "required" || field === "default" || field === "description") && !byField[field])
      byField[field] = issue;
    else rest.push(issue);
  }
  return { byField, rest };
}

/** Findings under `key` (`vars`, `inputs`, `inputSchema`) that no single input's row claims. */
export function workflowKeyIssues(
  issues: readonly DraftIssue[],
  key: string,
  claimed: readonly string[] = [],
): DraftIssue[] {
  return issues.filter(
    (issue) =>
      (issue.path === key || issue.path.startsWith(`${key}.`) || issue.path.startsWith(`${key}[`)) &&
      !claimed.some(
        (name) => issue.path === `${key}.fields.${name}` || issue.path.startsWith(`${key}.fields.${name}.`),
      ),
  );
}

/* ---------- variables ---------- */

export function readVars(workflow: { vars?: unknown }): Record<string, unknown> | undefined {
  if (workflow.vars === undefined || workflow.vars === null) return {};
  return isRecord(workflow.vars) ? workflow.vars : undefined;
}

/** `var-1`, `var-2`, … - the first free name. */
export function freshVarName(vars: Record<string, unknown>, taken: Iterable<string> = []): string {
  const used = new Set([...Object.keys(vars), ...taken]);
  for (let n = 1; ; n += 1) if (!used.has(`var-${n}`)) return `var-${n}`;
}

/** The whole next `vars`: one entry set, renamed or removed, the order kept. */
export function setVars(
  vars: Record<string, unknown>,
  change: { from?: string; to?: string; value?: unknown },
): DraftOperation {
  const entries = Object.entries(vars);
  let next: [string, unknown][];
  if (change.from === undefined) next = [...entries, [change.to!, change.value]];
  else if (change.to === undefined) next = entries.filter(([name]) => name !== change.from);
  else
    next = entries.map(([name, value]) =>
      name === change.from ? [change.to!, Object.hasOwn(change, "value") ? change.value : value] : [name, value],
    );
  return { op: "setWorkflow", vars: next.length ? Object.fromEntries(next) : null };
}

/** A variable's value as its box shows it: YAML that reads back as the same value. */
export function varText(value: unknown): string {
  if (value === undefined || value === null) return "";
  if (typeof value === "string") {
    try {
      if (parseYaml(value) === value) return value;
    } catch {
      // Not plain YAML on its own: quoted below.
    }
    return JSON.stringify(value);
  }
  if (typeof value === "number" || typeof value === "boolean") return `${value}`;
  return JSON.stringify(value) ?? "";
}

/** A variable's value typed as YAML: `beta`, `3`, `true`, `[a, b]`. */
export function parseVarValue(text: string): { value: unknown } | { error: string } {
  try {
    const value = parseYaml(text) as unknown;
    return { value: value === undefined ? null : value };
  } catch (error) {
    return { error: `This is not valid YAML: ${(error as Error).message.split("\n")[0]}` };
  }
}

/**
 * Whether `setWorkflow` takes `vars`, `inputs` and `inputSchema`. Added at 2.38 on the held
 * configuration branch, so on main from 2.75: a 2.42-2.74 daemon is main from before that
 * landing, whose strict `setWorkflow` refuses them (Cal on #1711). Unknown is taken as yes.
 */
export function launchInputsSupported(daemon: string | undefined): boolean {
  if (daemon === undefined) return true;
  const [major, minor] = daemon.split(".").map(Number);
  if (major === undefined || minor === undefined || Number.isNaN(major) || Number.isNaN(minor)) return false;
  return major > 2 || (major === 2 && minor >= 75);
}
