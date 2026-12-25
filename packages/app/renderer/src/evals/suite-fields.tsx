/**
 * The controls of the suite editor (#2476): a field of text that writes a value, a choice, and a
 * list of entries of which one is open. Each is a `ConfigField` or made of them, so every field says
 * which key of the file it writes and has its own problem under it.
 */
import { useEffect, useId, useLayoutEffect, useRef, useState, type JSX, type ReactNode } from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import type { EvalProblemView } from "@orrery/protocol";
import { Button, ConfigField, counted, textClass } from "../ui/index.js";
import { ProblemList } from "./problem-list.js";
import { entryOf, isEntry, problemsOf, same, textOf, type Path } from "./suite-model.js";

interface FieldProps {
  label: string;
  path: Path;
  help?: string | undefined;
  error?: string | undefined;
}

const shell = ({ label, path, help, error }: FieldProps) => ({
  label,
  path: path.join("."),
  ...(help === undefined ? {} : { help }),
  ...(error === undefined ? {} : { error }),
});
const inputClass = (error: string | undefined, more = ""): string =>
  `orrery-input ${textClass("mono-body")}${error === undefined ? "" : " orrery-input--invalid"}${more}`;

const identity = (text: string): unknown => text;
/** Words, where an empty field is the key left out. */
const words = (text: string): unknown => (text === "" ? undefined : text);

export interface TypedFieldProps extends FieldProps {
  value: unknown;
  onChange: (value: unknown) => void;
  /** Both ways between the text and the value. Without them the value is the words themselves. */
  parse?: (text: string) => unknown;
  format?: (value: unknown) => string;
  /** More than one makes it a box of lines. */
  rows?: number;
  placeholder?: string | undefined;
  /** An empty field is the empty text and not a key left out. */
  keep?: boolean;
  readOnly?: boolean;
}

/**
 * A field of text whose value need not be text. What was typed stays as typed while it still means
 * the value that is held (`1.0` on the way to `1.05`), and gives way when the value came from
 * anywhere else: a discard, a reload, another entry taking this one's place.
 */
export function TypedField({
  value,
  onChange,
  parse,
  format = textOfAny,
  rows = 1,
  placeholder,
  keep = false,
  readOnly = false,
  ...field
}: TypedFieldProps): JSX.Element {
  const read = parse ?? (keep ? identity : words);
  const [typed, setTyped] = useState(() => format(value));
  const text = same(read(typed), value) ? typed : format(value);
  return (
    <ConfigField {...shell(field)}>
      {(control) => {
        const common = {
          ...control,
          value: text,
          readOnly,
          spellCheck: rows > 1,
          autoComplete: "off",
          ...(placeholder === undefined ? {} : { placeholder }),
          onChange: (event: { target: { value: string } }) => {
            setTyped(event.target.value);
            onChange(read(event.target.value));
          },
        };
        return rows > 1 ? (
          <textarea {...common} rows={rows} className={inputClass(field.error, " orrery-evals__lines")} />
        ) : (
          <input {...common} type="text" className={inputClass(field.error)} />
        );
      }}
    </ConfigField>
  );
}

const textOfAny = (value: unknown): string =>
  typeof value === "string" ? value : value === undefined ? "" : JSON.stringify(value);

export interface Option {
  value: string;
  label: string;
}

/**
 * One of a list. A value the list does not have is drawn as the file has it, and stays until the
 * person chooses another: a workflow that was removed is not quietly swapped for the first one.
 */
export function ChoiceField({
  value,
  options,
  onChange,
  ...field
}: FieldProps & { value: string; options: readonly Option[]; onChange: (value: string) => void }): JSX.Element {
  const known = options.some((option) => option.value === value);
  return (
    <ConfigField {...shell(field)}>
      {(control) => (
        <select
          {...control}
          className={`orrery-input orrery-evals__choice ${textClass("body")}${field.error === undefined ? "" : " orrery-input--invalid"}`}
          value={value}
          onChange={(event) => onChange(event.target.value)}
        >
          {!known && <option value={value}>{value === "" ? "Choose one" : `${value} (as the file has it)`}</option>}
          {options.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>
      )}
    </ConfigField>
  );
}

/** The problems no field here takes. */
export function Leftover({ problems }: { problems: readonly EvalProblemView[] }): JSX.Element | null {
  if (problems.length === 0) return null;
  return (
    <div className="orrery-evals__refusal">
      <ProblemList label="Problems" problems={problems} />
    </div>
  );
}

export interface EntriesProps {
  /** What the list is called to a screen reader. */
  label: string;
  /** One of them: "case". */
  noun: string;
  path: Path;
  items: readonly unknown[];
  problems: readonly EvalProblemView[];
  /** What a closed entry says after its id. */
  summary: (entry: Record<string, unknown>, at: number) => string;
  children: (entry: Record<string, unknown>, at: number, problems: readonly EvalProblemView[]) => ReactNode;
  onRemove: (at: number) => void;
  /** The last one cannot be taken out. */
  least?: number;
  open: number | undefined;
  onOpen: (at: number | undefined) => void;
  /** The control that adds one. Focus goes to it when none is left. */
  add: ReactNode;
  /** Buttons of an entry, beside Remove. */
  actions?: (at: number) => ReactNode;
}

/**
 * Cases, versions or graders: a row each, and the one that is open under its row. Adding one opens
 * it with focus in its first field; removing one leaves focus on the row that took its place. A
 * removal does not ask, because the draft is what it changes and Discard is the way back.
 */
export function Entries(props: EntriesProps): JSX.Element {
  const { label, noun, path, items, summary, children, onRemove, least = 0, open, onOpen, add, actions } = props;
  const problems = problemsOf(props.problems, path.join("."));
  const region = useId();
  const root = useRef<HTMLDivElement>(null);
  const count = useRef(items.length);
  const heads = (): NodeListOf<HTMLElement> =>
    root.current!.querySelectorAll<HTMLElement>(":scope > ul > li > .orrery-evals__entry-head");

  const removed = useRef<number | undefined>(undefined);
  useLayoutEffect(() => {
    const grew = items.length > count.current;
    count.current = items.length;
    if (removed.current !== undefined) {
      const at = Math.min(removed.current, items.length - 1);
      removed.current = undefined;
      (heads()[at] ?? root.current!.querySelector<HTMLElement>(":scope > .orrery-evals__actions button"))?.focus();
    } else if (grew && open === items.length - 1) {
      document.getElementById(`${region}-${open}`)?.querySelector<HTMLElement>("input, select, textarea")?.focus();
    }
  }, [items.length, open, region]);

  const cards = items.map((item, at) => ({ item, own: problems.within([at]) }));
  const rest = problems.rest();
  return (
    <div ref={root} className="orrery-evals__entries">
      <Leftover problems={rest} />
      <ul className="orrery-evals__entry-list" aria-label={label}>
        {cards.map(({ item, own }, at) => {
          const entry = entryOf(item);
          const name = textOf(entry["id"]) || `${noun} ${at + 1}`;
          const shown = open === at;
          return (
            <li key={at} className="orrery-evals__entry">
              <button
                type="button"
                className={`orrery-bare orrery-evals__entry-head ${textClass("label")}`}
                aria-expanded={shown}
                aria-controls={`${region}-${at}`}
                onClick={() => onOpen(shown ? undefined : at)}
              >
                <span className={`orrery-evals__caret${shown ? " orrery-evals__caret--open" : ""}`} aria-hidden="true">
                  {CHROME_GLYPHS.crumbSeparator}
                </span>
                <span className={`orrery-evals__entry-id ${textClass("mono-strong")}`}>{name}</span>
                <span className={`orrery-evals__entry-about ${textClass("caption")}`}>{summary(entry, at)}</span>
                {own.length > 0 && (
                  <span className={`orrery-evals__refusal ${textClass("caption")}`}>
                    {counted(own.length, "problem")}
                  </span>
                )}
              </button>
              {shown && (
                <div id={`${region}-${at}`} className="orrery-evals__entry-body" role="group" aria-label={name}>
                  {isEntry(item) ? (
                    children(entry, at, own)
                  ) : (
                    <Leftover
                      problems={[
                        { path: [...path, at].join("."), message: `This is not a ${noun}. Edit it in the file.` },
                      ]}
                    />
                  )}
                  <div className="orrery-evals__actions">
                    {actions?.(at)}
                    {items.length > least && (
                      <Button
                        size="sm"
                        tone="ghost"
                        onClick={() => {
                          removed.current = at;
                          onOpen(undefined);
                          onRemove(at);
                        }}
                      >
                        {`Remove this ${noun}`}
                      </Button>
                    )}
                  </div>
                </div>
              )}
            </li>
          );
        })}
      </ul>
      <div className="orrery-evals__actions">{add}</div>
    </div>
  );
}

/** Name one more thing and add it: an input the workflow does not declare. */
export function AddByName({
  label,
  action,
  taken,
  onAdd,
}: {
  label: string;
  action: string;
  taken: readonly string[];
  onAdd: (name: string) => void;
}): JSX.Element {
  const [name, setName] = useState("");
  const trimmed = name.trim();
  const reason =
    trimmed === "" ? "Give it a name first" : taken.includes(trimmed) ? `${trimmed} is already here` : undefined;
  const send = (): void => {
    if (reason !== undefined) return;
    onAdd(trimmed);
    setName("");
  };
  return (
    <form
      className="orrery-evals__actions"
      onSubmit={(event) => {
        event.preventDefault();
        send();
      }}
    >
      <input
        className={inputClass(undefined)}
        type="text"
        aria-label={label}
        placeholder={label}
        value={name}
        spellCheck={false}
        autoComplete="off"
        onChange={(event) => setName(event.target.value)}
      />
      <Button size="sm" onClick={send} disabled={reason !== undefined} {...(reason ? { disabledReason: reason } : {})}>
        {action}
      </Button>
    </form>
  );
}

/** Focus on the heading of a page that has just been opened in place of another. */
export function useFocusOnOpen<T extends HTMLElement>(): React.RefObject<T | null> {
  const ref = useRef<T>(null);
  useEffect(() => ref.current?.focus(), []);
  return ref;
}
