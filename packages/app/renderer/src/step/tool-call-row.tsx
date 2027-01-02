/**
 * `ToolCallRow` — one tool call a step's agent made, as a head that always reads and a
 * body that opens.
 *
 * The head is the row: the tool's name in mono (rule 8 — a tool name is something Orrery
 * produced), a one-line argument summary that truncates rather than wraps, and the state.
 * State is never colour alone (rule 4): `.orrery-tool--pending`, `--failed` and `--awaiting`
 * tint the row, and the word beside the name is what actually says which. A call waiting
 * on a person also says what it is waiting to be allowed to do, because that is the one
 * thing a person looking at the screen can act on.
 *
 * The body is `args` and `result` verbatim, in a well. Both were cut to 2,000 characters
 * when the event was written (`toolCallBody` in `@orrery/core`, #220) and carry their full
 * length, so a body that was cut says so with the number rather than ending mid-token and
 * letting the reader assume that was all of it.
 *
 * It is a `<details>`, not a `useState`: the disclosure triangle, the `Enter`/`Space`
 * contract and the "expanded" state a screen reader announces are all the element's, and a
 * hand-rolled one would be a second, worse implementation of a widget the platform has.
 * (`Menu` is the primitive for *popovers*; an inline disclosure is not one.)
 *
 * With `files` (#2541) the body also has what the call was about: the paths the agent reported,
 * as links with a menu, the paths in what it was called with and what came back, and a strip of the
 * pictures it returned. The head stays text: a link inside a `summary` would be a control inside
 * a control.
 */
import { useMemo, type JSX } from "react";
import {
  FileMenu,
  LinkedText,
  MediaStrip,
  PathLink,
  pathsIn,
  pathsInArguments,
  reportedPath,
  type NamedFile,
  type PathToken,
  type RunPlace,
} from "../files/index.js";
import { MEDIA_ROWS } from "./line-buffer.js";
import { Text, textClass } from "../ui/index.js";
import type { ToolCall, ToolCallState } from "./tool-calls.js";

/** The word beside the name. Colour is the third channel, never the first (rule 4). */
const STATE_WORD: Record<ToolCallState, string> = {
  pending: "running",
  ok: "done",
  failed: "failed",
  "awaiting-permission": "waiting for permission",
};

/** Which modifier the component layer draws for each state. `ok` is quiet (rule 6). */
const STATE_CLASS: Record<ToolCallState, string> = {
  pending: "orrery-tool--pending",
  ok: "",
  failed: "orrery-tool--failed",
  "awaiting-permission": "orrery-tool--awaiting",
};

export interface ToolCallRowProps {
  call: ToolCall;
  /** Open on first render. A failed call is worth opening; a hundred successful ones are not. */
  expanded?: boolean;
  /** Whose files the call names. Absent: this app cannot show files, and the row is text. */
  files?: { place: RunPlace; paths: boolean } | undefined;
}

export function ToolCallRow({ call, expanded, files }: ToolCallRowProps): JSX.Element {
  const open = expanded ?? call.state === "failed";
  const body = call.args !== undefined || call.result !== undefined;
  const named = useMemo(() => pathsOf(call, files), [call, files]);
  const pictures = files === undefined ? [] : (call.media ?? []);
  const omitted = files === undefined ? [] : (call.mediaOmitted ?? []);

  return (
    <details className={["orrery-tool", STATE_CLASS[call.state]].filter(Boolean).join(" ")} {...(open ? { open } : {})}>
      <summary className="orrery-tool__head">
        <span className={`orrery-tool__name ${textClass("mono-strong")}`}>{call.tool}</span>
        <span className={`orrery-tool__arg ${textClass("mono-id")}`}>{call.argSummary}</span>
        <span className={`orrery-tool__meta ${textClass("caption")}`}>
          {call.decision !== undefined && <span className="orrery-faint">{call.decision}</span>}
          <span>{STATE_WORD[call.state]}</span>
        </span>
      </summary>
      {call.question !== undefined && (
        <div className={`orrery-tool__body ${textClass("mono-log")}`}>{call.question}</div>
      )}
      {named.all.length > 0 && (
        <div className={`orrery-tool__body orrery-tool__files ${textClass("mono-log")}`}>
          {named.reported.map((file) => (
            <PathLink key={file.text} text={file.text} token={file} />
          ))}
          <FileMenu files={named.all} />
        </div>
      )}
      {files !== undefined && pictures.length > 0 && (
        <div className="orrery-tool__body">
          <MediaStrip
            rows={MEDIA_ROWS}
            files={pictures.map(({ id, name, mediaType, size }) => ({
              ref: { kind: "media", runId: files.place.runId, mediaId: id },
              name,
              mediaType,
              size,
            }))}
          />
        </div>
      )}
      {omitted.map((detail) => (
        <Text key={detail} style="caption" as="div" className="orrery-tool__body orrery-faint">
          {detail}
        </Text>
      ))}
      {body && (
        <div className={`orrery-tool__body ${textClass("mono-log")}`}>
          <Part label="args" body={call.args} paths={named.args} />
          <Part label="result" body={call.result} paths={named.result} />
        </div>
      )}
    </details>
  );
}

interface CallPaths {
  /** What the agent said the call touched. */
  reported: readonly NamedFile[];
  args: readonly PathToken[];
  result: readonly PathToken[];
  /** All of them once, for the menu. */
  all: readonly NamedFile[];
}

const NONE: CallPaths = { reported: [], args: [], result: [], all: [] };
/** As many files as a call's row lists. The rest are still in what it was called with. */
const MAX_FILES = 20;

function pathsOf(call: ToolCall, files: ToolCallRowProps["files"]): CallPaths {
  if (files === undefined || !files.paths) return NONE;
  const { place } = files;
  const reported = [...new Set(call.locations)].slice(0, MAX_FILES).flatMap((path) => {
    const ref = reportedPath(path, place);
    return ref === undefined ? [] : [{ text: path, ref }];
  });
  const cut = (body: ToolCall["args"]): boolean => body !== undefined && body.length > body.text.length;
  const args = call.args === undefined ? [] : pathsInArguments(call.args.text, place, cut(call.args));
  const result = call.result === undefined ? [] : pathsIn(call.result.text, place, cut(call.result));
  const written = (text: string | undefined, paths: readonly PathToken[]): NamedFile[] =>
    paths.map(({ start, end, ref, line }) => ({ text: text!.slice(start, end), ref, line }));
  const all = new Map<string, NamedFile>();
  for (const file of [...reported, ...written(call.args?.text, args), ...written(call.result?.text, result)]) {
    const key = JSON.stringify([file.ref, "line" in file ? file.line : undefined]);
    if (all.size < MAX_FILES && !all.has(key)) all.set(key, file);
  }
  return { reported, args, result, all: [...all.values()] };
}

function Part({
  label,
  body,
  paths,
}: {
  label: string;
  body: ToolCall["args"];
  paths: readonly PathToken[];
}): JSX.Element | null {
  if (body === undefined) return null;
  const cut = body.length - body.text.length;
  return (
    <>
      <Text style="caption" className="orrery-faint" as="div">
        {label}
        {cut > 0 &&
          ` — showing ${body.text.length.toLocaleString("en-US")} of ${body.length.toLocaleString("en-US")} characters`}
      </Text>
      <div>
        <LinkedText text={body.text} paths={paths} />
      </div>
    </>
  );
}
