/**
 * Which parts of a text are a file in a run's workspace (#2541), from the text alone: no call is
 * made here, and nothing here says that a file exists. The daemon says so when one is opened.
 *
 * - **In free text**, only a token in clear path form: absolute and inside the workspace, or
 *   relative with a slash and a file extension; with `:line` or `:line:column` after it. Never a
 *   bare word, a URL, a home folder, a variable or a path with `..` in it.
 * - **In data the agent's tool reported as a path** (a call's `locations`, a parameter that is a
 *   path), also a name alone, such as `README.md`.
 *
 * What a person sees is the path that is opened, so a token with a control, bidirectional or
 * other invisible character in it is not one, and neither is one the text was cut in the middle of.
 */
import type { FileRef } from "@orrery/protocol";

/** Where the text comes from, as far as the app has been told. */
export interface RunPlace {
  runId: string;
  /** The run's workspace (`runs.get`). Without it no absolute path is known to be inside. */
  root?: string | undefined;
  /** The step whose agent wrote it, and the folder that agent worked in once that is known. */
  step?: { id: string; cwd?: string | undefined };
}

export interface PathToken {
  /** Of the whole token, its line included, in the text it was found in. */
  start: number;
  end: number;
  ref: Extract<FileRef, { kind: "workspace" }>;
  line?: number;
}

/** A line of output has no more links than this: the rest of its paths stay text. */
export const MAX_PATHS_IN_TEXT = 20;
/** The protocol's own bound on a path. */
const MAX_PATH = 4096;

/** What separates tokens: white space, quotes, and what a path in a sentence or a command stands between. */
const TOKEN = /(?:[^\s"'`<>|*?=,;]|\ufeff)+/g;
/** Characters nobody sees, or that change where others are drawn. */
const UNSEEN = /[\p{Cc}\p{Cf}\p{Cs}\p{Co}\p{Cn}\p{Zl}\p{Zp}]/u;
const EXTENSION = /[^/\\]\.(?=[0-9_+-]*[A-Za-z])[A-Za-z0-9_+-]{1,16}$/;
const LINE = /^:([1-9]\d{0,6})(?::\d{1,7})?(?!\w)/;
const DRIVE = /^[A-Za-z]:[\\/]/;
/** `github.com/owner/file.ts` is an address without its scheme far more often than a folder. */
const HOSTNAME = /^[\w-]+(?:\.[\w-]+)*\.(?:com|org|net|io|dev|app|ai|edu|gov|co|uk|de|eu)$/i;
const CLOSERS: Readonly<Record<string, string | undefined>> = { "(": ")", "[": "]", "{": "}" };
const MAX_TRIMMED = 8;

/**
 * The paths in a text somebody wrote. `cut`: there was more of it, or more may come, so what
 * touches its end may be half a path.
 */
export function pathsIn(text: string, place: RunPlace, cut = false): PathToken[] {
  const found: PathToken[] = [];
  for (const match of text.matchAll(TOKEN)) {
    if (found.length === MAX_PATHS_IN_TEXT) break;
    let start = match.index;
    let token = match[0];
    if (token.length > MAX_PATH || !/[\\/]/.test(token) || UNSEEN.test(token)) continue;
    if (cut && start + token.length === text.length) continue;
    // Markdown's `[text](path)`: the target is the path, and it is shown as it is written.
    const target = token.indexOf("](");
    if (target !== -1) {
      start += target + 2;
      token = token.slice(target + 2);
    }
    const kept = trimmed(token);
    if (kept === undefined) continue;
    start += kept.start;
    token = token.slice(kept.start, kept.end);
    const windows = DRIVE.test(place.root ?? "");
    const colon = token.indexOf(":", windows && DRIVE.test(token) ? 2 : 0);
    const path = colon === -1 ? token : token.slice(0, colon);
    const line = colon === -1 ? null : LINE.exec(token.slice(colon));
    const absolute = isAbsolute(path, windows);
    if (!absolute && !relativeForm(path, windows)) continue;
    const ref = refOf(path, place);
    if (ref !== undefined)
      found.push({
        start,
        end: start + path.length + (line?.[0].length ?? 0),
        ref,
        ...(line ? { line: Number(line[1]) } : {}),
      });
  }
  return found;
}

/** A whole value that was reported as a path, by a tool or the agent. */
export function reportedPath(path: string, place: RunPlace): PathToken["ref"] | undefined {
  return mayNameFile(path) ? refOf(path, place) : undefined;
}

/**
 * Whether a whole value can be a path to a file at all, wherever it is: every character of it is
 * seen, and it neither climbs out of a folder nor names one. What a link has to pass (`file-link.ts`).
 */
export function mayNameFile(path: string): boolean {
  if (path === "" || path.length > MAX_PATH || UNSEEN.test(path) || path !== path.trim()) return false;
  const parts = path.split(/[\\/]/);
  return !path.includes("://") && !path.startsWith("~") && !parts.includes("..") && !["", "."].includes(parts.at(-1)!);
}

/** The parameters of the tools agents have that are a path and nothing else. */
const PATH_PARAMETERS = [
  "path",
  "file",
  "file_path",
  "filePath",
  "filepath",
  "filename",
  "absolute_path",
  "relative_path",
  "relative_workspace_path",
  "notebook_path",
  "target_file",
  "abs_path",
  "uri",
].join("|");

/**
 * The paths in a tool call's parameters, which are JSON as it was written, perhaps cut short: the
 * values of the parameters above, and what `pathsIn` finds in the rest. A value that is written
 * with escapes is not the path itself, so it stays text.
 */
export function pathsInArguments(text: string, place: RunPlace, cut = false): PathToken[] {
  const reported: PathToken[] = [];
  for (const match of text.matchAll(new RegExp(`"(?:${PATH_PARAMETERS})"\\s*:\\s*"([^"\\\\]*)"`, "g"))) {
    if (reported.length === MAX_PATHS_IN_TEXT) break;
    const path = match[1]!;
    const ref = reportedPath(path, place);
    const end = match.index + match[0].length - 1;
    if (ref !== undefined) reported.push({ start: end - path.length, end, ref });
  }
  const others = pathsIn(text, place, cut).filter(
    (other) => !reported.some((path) => other.start < path.end && path.start < other.end),
  );
  return [...reported, ...others].sort((a, b) => a.start - b.start).slice(0, MAX_PATHS_IN_TEXT);
}

/**
 * Where the path is in `token` once the sentence around it is taken off: punctuation at its end,
 * brackets around all of it, and a bracket whose other half is not in it. `src/(group)/[id].ts`
 * keeps its own. Nothing for a token with more of that than a sentence has.
 */
function trimmed(token: string): { start: number; end: number } | undefined {
  let [start, end] = [0, token.length];
  for (let taken = 0; taken <= MAX_TRIMMED; taken += 1) {
    const [first, last] = [token[start] ?? "", token[end - 1] ?? ""];
    if (last === "") return undefined;
    if (".:!…".includes(last)) end -= 1;
    else if (first in CLOSERS) {
      const close = closing(token, start, end);
      if (close !== undefined && close < end - 1) return { start, end };
      start += 1;
      if (close !== undefined) end -= 1;
    } else if (Object.values(CLOSERS).includes(last) && !opened(token, start, end)) end -= 1;
    else return { start, end };
  }
  return undefined;
}

/** Where the bracket at `start` is closed. */
function closing(token: string, start: number, end: number): number | undefined {
  const [open, close] = [token[start]!, CLOSERS[token[start]!]!];
  let depth = 0;
  for (let at = start; at < end; at += 1) {
    if (token[at] === open) depth += 1;
    else if (token[at] === close && --depth === 0) return at;
  }
  return undefined;
}

/** Whether the bracket at the end was opened in the token. */
function opened(token: string, start: number, end: number): boolean {
  const close = token[end - 1]!;
  let depth = 0;
  for (let at = end - 1; at >= start; at -= 1) {
    if (token[at] === close) depth += 1;
    else if (CLOSERS[token[at]!] === close && --depth === 0) return true;
  }
  return false;
}

const isAbsolute = (path: string, windows: boolean): boolean => (windows ? DRIVE.test(path) : path.startsWith("/"));

const partsOf = (path: string, windows: boolean): string[] => path.split(windows ? /[\\/]/ : "/");

/** A relative path that says so by itself: a slash, and a file's extension at its end. */
function relativeForm(path: string, windows: boolean): boolean {
  const parts = partsOf(path, windows);
  if (parts.length < 2 || !EXTENSION.test(`/${parts.at(-1)!}`)) return false;
  return !/^[~$%@]/.test(path) && !HOSTNAME.test(parts[0]!);
}

/** The ref of a path, or nothing when it is not inside the run's workspace as far as anyone can tell from it. */
function refOf(path: string, { runId, root, step }: RunPlace): PathToken["ref"] | undefined {
  const cwd = step?.cwd;
  const windows = DRIVE.test(root ?? cwd ?? "");
  const parts = partsOf(path, windows);
  // Up and out again cannot be told from here, and a folder is not a file.
  if (parts.includes("..") || parts.at(-1) === "" || parts.at(-1) === ".") return undefined;
  const at = step === undefined ? {} : { stepRunId: step.id };
  if (!isAbsolute(path, windows)) {
    if (path.startsWith("/") || path.startsWith("\\") || path.startsWith("~")) return undefined;
    return { kind: "workspace", runId, ...at, path };
  }
  if (cwd !== undefined && inside(path, cwd, windows)) return { kind: "workspace", runId, ...at, path };
  if (root !== undefined && inside(path, root, windows)) return { kind: "workspace", runId, path };
  return undefined;
}

function inside(path: string, folder: string, windows: boolean): boolean {
  const same = (text: string): string => (windows ? text.replaceAll("\\", "/").toLowerCase() : text);
  const base = same(folder).replace(/\/+$/, "");
  return base !== "" && same(path).startsWith(`${base}/`);
}
