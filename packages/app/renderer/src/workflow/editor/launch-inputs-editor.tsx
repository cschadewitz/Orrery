/**
 * The workflow's launch inputs and variables in the inspector (#1376): what Launch work asks
 * for when this workflow starts, built without opening the YAML.
 *
 * Each input is a small group of fields - name, type, required, default, help - and each
 * commit is one `setWorkflow` and one undo step, like every other field in the inspector. A
 * problem the form can see before sending (a duplicate name, a default that is not a number)
 * stays on its field and nothing is sent; the daemon's validation names the rest on the field
 * it belongs to (`inputSchema.fields.count.default`), and publish waits until it is fixed.
 *
 * Constraints the form has no control for (`enum`, `minLength`, `properties`, …) are kept as
 * they are and their problems listed under the input. A schema the form cannot show faithfully
 * is left to the YAML rather than rewritten.
 */
import { useEffect, useState, type JSX } from "react";
import type { DraftIssue, DraftOperation } from "@orrery/protocol";
import { Button, ConfigField, Menu, Text, textClass } from "../../ui/index.js";
import { CommitInput, display } from "./commit-input.js";
import { SEVERITY_GLYPH, SEVERITY_WORD } from "./issue-words.js";
import {
  LAUNCH_INPUT_TYPES,
  UNKNOWN_POLICIES,
  addInput,
  declareDescribed,
  defaultText,
  freshInputName,
  freshVarName,
  inputIssues,
  nameProblem,
  parseDefault,
  parseVarValue,
  readLaunchInputs,
  readVars,
  removeInput,
  renameInput,
  setHelp,
  setUnknownPolicy,
  setVars,
  updateInput,
  varText,
  workflowKeyIssues,
  type LaunchInput,
  type LaunchInputsModel,
} from "./launch-inputs.js";

export interface LaunchInputsEditorProps {
  workflow: { vars?: unknown; inputs?: unknown; inputSchema?: unknown } | undefined;
  /** The draft's findings about the workflow itself (no graph, no node). */
  issues: readonly DraftIssue[];
  readOnly: boolean;
  onApply: (ops: DraftOperation[]) => Promise<boolean>;
}

const UNKNOWN_WORDS: Record<string, string> = {
  allow: "Pass them through",
  warn: "Pass them through with a warning",
  reject: "Refuse the launch",
};

export function LaunchInputsEditor({ workflow, issues, readOnly, onApply }: LaunchInputsEditorProps): JSX.Element {
  const model = readLaunchInputs(workflow ?? {});
  const vars = readVars(workflow ?? {});
  return (
    <>
      <div className="orrery-inspector__group">Launch inputs</div>
      {model === undefined ? (
        <Text style="caption">
          The launch inputs use a form this editor cannot show. Edit inputSchema and inputs in the YAML.
        </Text>
      ) : (
        <LaunchInputs model={model} issues={issues} readOnly={readOnly} onApply={onApply} />
      )}
      <div className="orrery-inspector__group">Variables</div>
      {vars === undefined ? (
        <Text style="caption">The variables are not a list of names and values. Edit vars in the YAML.</Text>
      ) : (
        <Variables vars={vars} issues={issues} readOnly={readOnly} onApply={onApply} />
      )}
    </>
  );
}

function LaunchInputs({
  model,
  issues,
  readOnly,
  onApply,
}: {
  model: LaunchInputsModel;
  issues: readonly DraftIssue[];
  readOnly: boolean;
  onApply: (ops: DraftOperation[]) => Promise<boolean>;
}): JSX.Element {
  const names = model.inputs.map((input) => input.name);
  const loose = workflowKeyIssues(issues, "inputSchema", names).concat(workflowKeyIssues(issues, "inputs"));
  return (
    <>
      <Text style="caption">
        What Launch work asks for when this workflow starts. A run&apos;s steps read each one as a variable.
      </Text>
      {model.inputs.length === 0 && <Text style="caption">No launch inputs yet.</Text>}
      {model.inputs.map((input) => (
        <LaunchInputFields
          key={input.name}
          model={model}
          input={input}
          issues={issues}
          readOnly={readOnly}
          onApply={onApply}
        />
      ))}
      {model.describedOnly.map(({ name, description }) => (
        <div key={name} className="orrery-wfedit__row" role="group" aria-label={`Described input ${name}`}>
          <span className={textClass("mono-body")}>{name}</span>
          <Text style="caption">{`${description} — described, but Launch work does not ask for it.`}</Text>
          {!readOnly && (
            <Button size="sm" onClick={() => void onApply(declareDescribed(model, name))}>
              Ask for it at launch
            </Button>
          )}
        </div>
      ))}
      <IssueList issues={loose} label="Problems with the launch inputs" />
      {!readOnly && (
        <div className="orrery-wfedit__row">
          <Button size="sm" onClick={() => void onApply(addInput(model, freshInputName(model)))}>
            Add launch input
          </Button>
        </div>
      )}
      {(model.inputs.length > 0 || model.unknown !== undefined) && (
        <ConfigField
          label="Other launch vars"
          path="inputSchema.unknown"
          help="Vars a launch supplies that are neither declared here nor among the variables below."
        >
          {(control) =>
            readOnly ? (
              <span {...control} className={textClass("body")}>
                {UNKNOWN_WORDS[model.unknown ?? "allow"] ?? model.unknown}
              </span>
            ) : (
              <Menu
                label="Other launch vars"
                items={UNKNOWN_POLICIES.map((policy) => ({ id: policy, label: UNKNOWN_WORDS[policy]!, hint: policy }))}
                onChoose={(item) =>
                  item.id !== (model.unknown ?? "allow") &&
                  void onApply(
                    setUnknownPolicy(model, item.id === "allow" && model.unknown === undefined ? undefined : item.id),
                  )
                }
                triggerClassName={`orrery-input ${textClass("body")}`}
                triggerProps={control}
              >
                {UNKNOWN_WORDS[model.unknown ?? "allow"] ?? model.unknown}
              </Menu>
            )
          }
        </ConfigField>
      )}
    </>
  );
}

function LaunchInputFields({
  model,
  input,
  issues,
  readOnly,
  onApply,
}: {
  model: LaunchInputsModel;
  input: LaunchInput;
  issues: readonly DraftIssue[];
  readOnly: boolean;
  onApply: (ops: DraftOperation[]) => Promise<boolean>;
}): JSX.Element {
  const { name, declaration } = input;
  const at = `inputSchema.fields.${name}`;
  const found = inputIssues(issues, name);
  const [nameError, setNameError] = useState<string | undefined>(undefined);
  const [defaultError, setDefaultError] = useState<string | undefined>(undefined);
  useEffect(() => setDefaultError(undefined), [declaration.default, declaration.type]);
  const shown = (local: string | undefined, issue: DraftIssue | undefined) =>
    local ?? (issue?.severity === "error" ? issue.message : undefined);
  const type = typeof declaration.type === "string" ? declaration.type : "";
  const help = typeof declaration.description === "string" ? declaration.description : (model.descriptions[name] ?? "");
  const typeError = shown(undefined, found.byField.type);
  const requiredError = shown(undefined, found.byField.required);
  const defaultShown = shown(defaultError, found.byField.default);
  const helpError = shown(undefined, found.byField.description);

  return (
    <div className="orrery-wfedit__launch-input" role="group" aria-label={`Launch input ${name}`}>
      <ConfigField label="Name" path={at} {...(nameError ? { error: nameError } : {})}>
        {(control) => (
          <span className="orrery-wfedit__row">
            <CommitInput
              control={control}
              value={name}
              mono
              readOnly={readOnly}
              onCommit={(to) => {
                const problem = nameProblem(
                  model.inputs.map((other) => other.name),
                  name,
                  to,
                );
                setNameError(problem);
                if (problem !== undefined) return false;
                void onApply(renameInput(model, name, to));
              }}
            />
            {!readOnly && (
              <Button size="sm" onClick={() => void onApply(removeInput(model, name))}>
                Remove
              </Button>
            )}
          </span>
        )}
      </ConfigField>
      <ConfigField
        label="Type"
        path={`${at}.type`}
        help="A secret input takes the id of a configured secret, never the secret itself."
        {...(typeError ? { error: typeError } : {})}
      >
        {(control) =>
          readOnly ? (
            <span {...control} className={textClass("mono-body")}>
              {type}
            </span>
          ) : (
            <Menu
              label={`Type of ${name}`}
              items={LAUNCH_INPUT_TYPES.map((t) => ({ id: t, label: t }))}
              onChoose={(item) => item.id !== type && void onApply(updateInput(model, name, { type: item.id }))}
              triggerClassName={`orrery-input ${textClass("mono-body")}`}
              triggerProps={control}
            >
              {type || "Choose"}
            </Menu>
          )
        }
      </ConfigField>
      <ConfigField
        label="Required"
        path={`${at}.required`}
        help="Launch work will not start the run without it. A default or a variable counts."
        {...(requiredError ? { error: requiredError } : {})}
      >
        {(control) =>
          readOnly ? (
            <span {...control} className={textClass("mono-body")}>
              {declaration.required === true ? "yes" : "no"}
            </span>
          ) : (
            <Menu
              label={`Whether ${name} is required`}
              items={[
                { id: "yes", label: "yes" },
                { id: "no", label: "no" },
              ]}
              onChoose={(item) => {
                const required = item.id === "yes";
                if (required !== (declaration.required === true))
                  void onApply(updateInput(model, name, { required: required ? true : undefined }));
              }}
              triggerClassName={`orrery-input ${textClass("mono-body")}`}
              triggerProps={control}
            >
              {declaration.required === true ? "yes" : "no"}
            </Menu>
          )
        }
      </ConfigField>
      <ConfigField
        label="Default"
        path={`${at}.default`}
        {...(type === "object" || type === "array" ? { help: "As YAML." } : {})}
        {...(defaultShown ? { error: defaultShown } : {})}
      >
        {(control) =>
          type === "boolean" && !readOnly ? (
            <Menu
              label={`Default for ${name}`}
              items={[
                { id: "true", label: "true" },
                { id: "false", label: "false" },
                { id: "", label: "(not set)" },
              ]}
              onChoose={(item) =>
                void onApply(updateInput(model, name, { default: item.id === "" ? undefined : item.id === "true" }))
              }
              triggerClassName={`orrery-input ${textClass("mono-body")}`}
              triggerProps={control}
            >
              {declaration.default === undefined ? "(not set)" : display(declaration.default)}
            </Menu>
          ) : (
            <CommitInput
              control={control}
              value={defaultText(declaration.default)}
              mono
              readOnly={readOnly}
              {...(type === "number" || type === "integer" ? { inputMode: "numeric" as const } : {})}
              onCommit={(text) => {
                const parsed = parseDefault(type, text);
                if ("error" in parsed) {
                  setDefaultError(parsed.error);
                  return false;
                }
                setDefaultError(undefined);
                void onApply(updateInput(model, name, { default: parsed.value }));
              }}
            />
          )
        }
      </ConfigField>
      <ConfigField
        label="Help"
        path={`${at}.description`}
        help="What Launch work shows beside the field."
        {...(helpError ? { error: helpError } : {})}
      >
        {(control) => (
          <CommitInput
            control={control}
            value={help}
            multiline
            readOnly={readOnly}
            onCommit={(text) => void onApply(setHelp(model, name, text))}
          />
        )}
      </ConfigField>
      <IssueList issues={found.rest} label={`Problems with ${name}`} />
    </div>
  );
}

function Variables({
  vars,
  issues,
  readOnly,
  onApply,
}: {
  vars: Record<string, unknown>;
  issues: readonly DraftIssue[];
  readOnly: boolean;
  onApply: (ops: DraftOperation[]) => Promise<boolean>;
}): JSX.Element {
  const names = Object.keys(vars);
  return (
    <>
      <Text style="caption">
        Values every run of this workflow starts with. A launch input&apos;s value, when given, replaces one.
      </Text>
      {names.length === 0 && <Text style="caption">No variables yet.</Text>}
      {names.map((name) => (
        <VariableFields key={name} name={name} vars={vars} issues={issues} readOnly={readOnly} onApply={onApply} />
      ))}
      <IssueList
        issues={workflowKeyIssues(issues, "vars").filter((issue) => !names.some((n) => issue.path === `vars.${n}`))}
        label="Problems with the variables"
      />
      {!readOnly && (
        <div className="orrery-wfedit__row">
          <Button size="sm" onClick={() => void onApply([setVars(vars, { to: freshVarName(vars), value: "" })])}>
            Add variable
          </Button>
        </div>
      )}
    </>
  );
}

function VariableFields({
  name,
  vars,
  issues,
  readOnly,
  onApply,
}: {
  name: string;
  vars: Record<string, unknown>;
  issues: readonly DraftIssue[];
  readOnly: boolean;
  onApply: (ops: DraftOperation[]) => Promise<boolean>;
}): JSX.Element {
  const [nameError, setNameError] = useState<string | undefined>(undefined);
  const [valueError, setValueError] = useState<string | undefined>(undefined);
  const value = vars[name];
  useEffect(() => setValueError(undefined), [value]);
  const issue = issues.find((i) => i.path === `vars.${name}` && i.severity === "error");
  const valueShown = valueError ?? issue?.message;
  return (
    <div className="orrery-wfedit__launch-input" role="group" aria-label={`Variable ${name}`}>
      <ConfigField label="Name" path={`vars.${name}`} {...(nameError ? { error: nameError } : {})}>
        {(control) => (
          <span className="orrery-wfedit__row">
            <CommitInput
              control={control}
              value={name}
              mono
              readOnly={readOnly}
              onCommit={(to) => {
                const problem = nameProblem(Object.keys(vars), name, to, "variable");
                setNameError(problem);
                if (problem !== undefined) return false;
                void onApply([setVars(vars, { from: name, to })]);
              }}
            />
            {!readOnly && (
              <Button size="sm" onClick={() => void onApply([setVars(vars, { from: name })])}>
                Remove
              </Button>
            )}
          </span>
        )}
      </ConfigField>
      <ConfigField
        label="Value"
        path={`vars.${name}`}
        help="As YAML: beta, 3, true, [a, b]."
        {...(valueShown ? { error: valueShown } : {})}
      >
        {(control) => (
          <CommitInput
            control={control}
            value={varText(value)}
            mono
            readOnly={readOnly}
            onCommit={(text) => {
              const parsed = parseVarValue(text);
              if ("error" in parsed) {
                setValueError(parsed.error);
                return false;
              }
              setValueError(undefined);
              void onApply([setVars(vars, { from: name, to: name, value: parsed.value })]);
            }}
          />
        )}
      </ConfigField>
    </div>
  );
}

function IssueList({ issues, label }: { issues: readonly DraftIssue[]; label: string }): JSX.Element | null {
  if (issues.length === 0) return null;
  return (
    <ul className="orrery-wfedit__issues" aria-label={label}>
      {issues.map((issue, index) => (
        <li key={index} className={textClass("caption")}>
          <span aria-hidden="true">{SEVERITY_GLYPH[issue.severity]}</span> {SEVERITY_WORD[issue.severity]}:{" "}
          {issue.message}
        </li>
      ))}
    </ul>
  );
}
