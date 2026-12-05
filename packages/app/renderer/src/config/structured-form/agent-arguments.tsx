/**
 * An agent's arguments in the settings form (#1364): a write-only list.
 *
 * `agents[].args` stays withheld (an argument can be a token, and nothing tells a flag from its
 * value), so this control is the one place the form draws it, and only on request. Until the
 * person asks to see this agent's arguments it says how many are set and offers to add one,
 * replace them all or clear them, none of which reads an existing value. Revealing is per agent
 * and lasts while this entry is on screen; it shows nothing the renderer did not already hold.
 * Review summaries and the change preview keep saying "withheld" whatever is revealed here.
 */
import { useState, type JSX } from "react";
import { Button, ConfigField, Text, counted, textClass } from "../../ui/index.js";
import { pathLabel } from "./collection-model.js";
import type { EditIntent } from "./contracts.js";
import type { StructuredFormProps } from "./structured-form.js";

const within = (path: readonly unknown[], prefix: readonly unknown[]): boolean =>
  prefix.length <= path.length && prefix.every((part, index) => part === path[index]);

/** Words for how many arguments are set, never what they are. */
export function argumentCount(value: unknown): string {
  if (value === undefined || value === null) return "No arguments.";
  if (!Array.isArray(value)) return "Arguments set in a form this control cannot edit. Use Edit YAML.";
  if (value.length === 0) return "No arguments.";
  const set = `${counted(value.length, "argument")} set.`;
  return value.length === 1 ? `${set} Its value is not shown.` : `${set} Values are not shown.`;
}

/** One argument per line; blank lines are dropped, every other line is kept exactly as typed. */
export const argumentLines = (text: string): string[] => text.split(/\r?\n/).filter((line) => line !== "");

const inputProps = { autoComplete: "off", spellCheck: false } as const;

export function AgentArguments({ form }: { form: StructuredFormProps }): JSX.Element {
  const { path, label, value } = form;
  const [revealed, setRevealed] = useState(false);
  const [adding, setAdding] = useState("");
  const [replacing, setReplacing] = useState<string | undefined>(undefined);
  const list = Array.isArray(value) && value.every((item) => typeof item === "string") ? value : undefined;
  const editable = value === undefined || value === null || list !== undefined;
  const errors = form.errors.filter((error) => within(error.path, path));
  const run = (edits: readonly EditIntent[], after?: () => void): void => {
    if (!form.access(edits).allowed) return;
    form.onEdit(edits);
    after?.();
  };
  const addEdits: readonly EditIntent[] =
    list === undefined
      ? [{ kind: "set", path, value: [adding] }]
      : [{ kind: "insert", path, index: list.length, value: adding }];
  const replaceEdits: readonly EditIntent[] = [{ kind: "set", path, value: argumentLines(replacing ?? "") }];
  const clearEdits: readonly EditIntent[] =
    form.shape.acceptsAbsent === true ? [{ kind: "remove", path }] : [{ kind: "set", path, value: [] }];
  const denied = (edits: readonly EditIntent[]): string | undefined => {
    const access = form.access(edits);
    return access.allowed ? undefined : access.reason;
  };
  const button = (text: string, edits: readonly EditIntent[], after?: () => void, ariaLabel?: string): JSX.Element => {
    const reason = denied(edits);
    return (
      <Button
        size="sm"
        {...(ariaLabel === undefined ? {} : { "aria-label": ariaLabel })}
        disabled={reason !== undefined}
        {...(reason === undefined ? {} : { disabledReason: reason })}
        onClick={() => run(edits, after)}
      >
        {text}
      </Button>
    );
  };
  return (
    <div className="orrery-config__section" role="group" aria-label={label}>
      <Text style="label-strong">{label}</Text>
      <Text style="caption">{argumentCount(value)}</Text>
      {errors.map((error) => (
        <Text key={`${pathLabel(error.path)}:${error.message}`} style="caption" role="alert">
          {`${pathLabel(error.path)}: ${error.message}`}
        </Text>
      ))}
      {editable && revealed && list !== undefined && (
        <>
          {list.map((argument, index) => {
            const itemPath = [...path, index];
            return (
              <div key={index} data-argument={index}>
                <ConfigField label={`Argument ${index + 1}`} path={pathLabel(itemPath)}>
                  {(control) => (
                    <input
                      {...control}
                      {...inputProps}
                      className={`orrery-input ${textClass("mono-body")}`}
                      value={argument}
                      onChange={(event) => run([{ kind: "set", path: itemPath, value: event.target.value }])}
                    />
                  )}
                </ConfigField>
                {button("Remove", [{ kind: "remove", path: itemPath }], undefined, `Remove argument ${index + 1}`)}
              </div>
            );
          })}
        </>
      )}
      {editable && (
        <>
          <ConfigField label="New argument" path={pathLabel(path)} help="Added after the arguments already set.">
            {(control) => (
              <input
                {...control}
                {...inputProps}
                className={`orrery-input ${textClass("mono-body")}`}
                value={adding}
                onChange={(event) => setAdding(event.target.value)}
              />
            )}
          </ConfigField>
          {adding === "" ? (
            <Button size="sm" disabled disabledReason="Type an argument first.">
              Add argument
            </Button>
          ) : (
            button("Add argument", addEdits, () => setAdding(""))
          )}
          {replacing === undefined ? (
            <Button size="sm" onClick={() => setReplacing("")}>
              Replace all arguments
            </Button>
          ) : (
            <>
              <ConfigField
                label="New arguments"
                path={pathLabel(path)}
                help="One argument per line. The arguments set now are replaced without being shown."
              >
                {(control) => (
                  <textarea
                    {...control}
                    {...inputProps}
                    className={`orrery-input ${textClass("mono-body")}`}
                    rows={3}
                    value={replacing}
                    onChange={(event) => setReplacing(event.target.value)}
                  />
                )}
              </ConfigField>
              {button("Replace", replaceEdits, () => setReplacing(undefined))}
              <Button size="sm" onClick={() => setReplacing(undefined)}>
                Cancel
              </Button>
            </>
          )}
          {list !== undefined && list.length > 0 && button("Clear arguments", clearEdits)}
          {list !== undefined && list.length > 0 && (
            <Button size="sm" aria-expanded={revealed} onClick={() => setRevealed((shown) => !shown)}>
              {revealed ? "Hide arguments" : "Show arguments"}
            </Button>
          )}
        </>
      )}
      {!editable && form.onShowRaw && <Button onClick={() => form.onShowRaw?.(path)}>Edit YAML</Button>}
    </div>
  );
}
