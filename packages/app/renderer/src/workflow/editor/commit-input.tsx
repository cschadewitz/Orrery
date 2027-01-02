/**
 * The inspector's text controls (#181), shared by the node fields and the workflow's launch
 * inputs (#1376): a field commits when it is left or on Enter, never per keystroke, so each
 * commit is one draft operation and one undo step.
 */
import { useEffect, useMemo, useState, type JSX } from "react";
import { parse as parseYaml, stringify as stringifyYaml } from "yaml";
import { useHoldsTypedText } from "../../typed-text.js";
import { textClass, type ConfigFieldControl } from "../../ui/index.js";

/** A value the form has no control for, as YAML. Parsed before it is sent; a parse error stays here. */
export function YamlInput({
  control,
  value,
  readOnly,
  onError,
  onCommit,
}: {
  control: ConfigFieldControl;
  value: unknown;
  readOnly: boolean;
  onError: (message: string | undefined) => void;
  onCommit: (value: unknown) => unknown;
}): JSX.Element {
  const text = useMemo(() => (value === undefined ? "" : stringifyYaml(value).trimEnd()), [value]);
  return (
    <CommitInput
      control={control}
      value={text}
      multiline
      mono
      readOnly={readOnly}
      onCommit={(next) => {
        if (next.trim() === "") return onCommit(undefined);
        try {
          onError(undefined);
          return onCommit(parseYaml(next) as unknown);
        } catch (error) {
          onError(`This is not valid YAML: ${(error as Error).message.split("\n")[0]}`);
          return false;
        }
      }}
    />
  );
}

/**
 * A text control that keeps its own text while it is being typed in and commits once - on
 * Enter (for one line) or when it is left. Escape puts the committed value back. `onCommit`
 * answers `false` when it sent nothing: the text is then still only in the field, and is said to
 * be (`typed-text.ts`).
 */
export function CommitInput({
  control,
  value,
  onCommit,
  multiline = false,
  mono = false,
  readOnly,
  pattern,
  inputMode,
  inputRef,
}: {
  control: ConfigFieldControl;
  value: string;
  onCommit: (value: string) => unknown;
  multiline?: boolean;
  mono?: boolean;
  readOnly: boolean;
  pattern?: string;
  inputMode?: "numeric";
  inputRef?: React.RefObject<HTMLInputElement | null>;
}): JSX.Element {
  const [text, setText] = useState(value);
  /** The text last handed over. It can differ from `value`, which its owner may spell its own way. */
  const [handed, setHanded] = useState<string>();
  useEffect(() => {
    setText(value);
    setHanded(undefined);
  }, [value]);
  useHoldsTypedText(!readOnly && text !== value && text !== handed);
  const commit = () => {
    if (text === value) return;
    if (pattern !== undefined && !new RegExp(pattern).test(text)) {
      setText(value);
      return;
    }
    if (onCommit(text) !== false) setHanded(text);
  };
  const className = `orrery-input ${textClass(mono ? "mono-body" : "body")}${multiline ? " orrery-wfedit__textarea" : ""}`;
  if (multiline)
    return (
      <textarea
        {...control}
        className={className}
        value={text}
        readOnly={readOnly}
        rows={Math.min(8, Math.max(2, text.split("\n").length))}
        onChange={(event) => setText(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Escape") setText(value);
          if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) commit();
        }}
      />
    );
  return (
    <input
      {...control}
      ref={inputRef}
      className={className}
      value={text}
      readOnly={readOnly}
      {...(inputMode ? { inputMode } : {})}
      onChange={(event) => setText(event.target.value)}
      onBlur={commit}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.preventDefault();
          commit();
        }
        if (event.key === "Escape") setText(value);
      }}
    />
  );
}

/** A value as one line of text: a string as itself, a number or boolean spelled, anything else as JSON. */
export function display(value: unknown): string {
  if (value === undefined || value === null) return "";
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return `${value}`;
  return JSON.stringify(value) ?? "";
}
