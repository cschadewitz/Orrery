/** Read eval suites (#2464) from the workspace's `evals/` directory. */
import { readFile } from "node:fs/promises";
import { basename, extname } from "node:path";
import { parse as parseYaml } from "yaml";
import { OrreryError } from "../errors.js";
import { EvalSuiteSchema, type EvalSuite } from "../model/evals.js";
import { expandPatterns } from "../util/glob.js";
import { sha256 } from "../util/hash.js";
import type { ValidationIssue } from "../workflow/validate.js";

/** Where suites live, relative to the configuration file. */
export const EVAL_SUITE_PATTERNS = ["evals/*.yaml", "evals/*.yml", "evals/*.json"] as const;

/** The largest suite file that is read. */
export const EVAL_SUITE_BYTES = 4 * 1024 * 1024;

const invalid = (sourceName: string, message: string, issues: ValidationIssue[]) =>
  new OrreryError("EVAL_INVALID", `${sourceName}: ${message}`, { issues });

/**
 * Where a parser gave up, and nothing else it said. Both parsers quote the text around the fault,
 * which may be a value nobody has yet been able to tell is protected, so their message is dropped
 * and the error is not kept as a cause.
 */
function whereItBroke(e: unknown, text: string): string {
  let at = (e as { linePos?: { line: number; col: number }[] }).linePos?.[0];
  const position = e instanceof SyntaxError ? /\bposition (\d+)\b/.exec(e.message)?.[1] : undefined;
  if (!at && position !== undefined) {
    const before = text.slice(0, Number(position)).split("\n");
    at = { line: before.length, col: before.at(-1)!.length + 1 };
  }
  return at ? `the text cannot be read at line ${at.line}, column ${at.col}` : "the text cannot be read";
}

/** A suite's text as a suite. Throws `EVAL_INVALID`, whose `details.issues` name each problem by path. */
export function parseEvalSuite(text: string, sourceName = "<inline>"): EvalSuite {
  if (Buffer.byteLength(text) > EVAL_SUITE_BYTES)
    throw invalid(sourceName, "the suite is too large", [
      { path: "", message: `a suite is at most ${EVAL_SUITE_BYTES} bytes` },
    ]);
  let raw: unknown;
  try {
    raw = sourceName.endsWith(".json") ? JSON.parse(text) : parseYaml(text, { logLevel: "error" });
  } catch (e) {
    throw invalid(sourceName, "cannot be parsed", [{ path: "", message: whereItBroke(e, text) }]);
  }
  const parsed = EvalSuiteSchema.safeParse(raw);
  if (!parsed.success)
    throw invalid(
      sourceName,
      "does not match the suite format",
      parsed.error.issues.map((i) => ({ path: i.path.join("."), message: i.message })),
    );
  return parsed.data;
}

/** One file found in `evals/`: a suite, or why it is not one. A broken file never hides the others. */
export type EvalSuiteFile = { file: string } & ({ suite: EvalSuite } | { error: OrreryError });

/**
 * Every suite file under `baseDir`, in file order. Two files with one id are both refused: which of
 * them ran would depend on their names.
 */
export async function loadEvalSuites(
  baseDir: string,
  patterns: readonly string[] = EVAL_SUITE_PATTERNS,
): Promise<EvalSuiteFile[]> {
  const found: EvalSuiteFile[] = [];
  for (const file of (await expandPatterns([...patterns], baseDir)).sort()) {
    try {
      const suite = parseEvalSuite(await readFile(file, "utf8"), basename(file));
      const stem = basename(file, extname(file));
      if (suite.id !== stem)
        throw invalid(basename(file), "the id and the file name differ", [
          { path: "id", message: `is "${suite.id}", so the file must be named ${suite.id}${extname(file)}` },
        ]);
      found.push({ file, suite });
    } catch (e) {
      const error =
        e instanceof OrreryError
          ? e
          : invalid(basename(file), "cannot be read", [
              { path: "", message: `the file cannot be read (${(e as NodeJS.ErrnoException).code ?? "unknown"})` },
            ]);
      found.push({ file, error });
    }
  }
  const files = new Map<string, number>();
  for (const f of found) if ("suite" in f) files.set(f.suite.id, (files.get(f.suite.id) ?? 0) + 1);
  return found.map((f) =>
    "suite" in f && files.get(f.suite.id)! > 1
      ? {
          file: f.file,
          error: invalid(basename(f.file), "another file has the same id", [
            { path: "id", message: `"${f.suite.id}" is used by ${files.get(f.suite.id)} files` },
          ]),
        }
      : f,
  );
}

/** JSON with every object's keys sorted, so equal content is equal text. */
function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map((v) => canonical(v === undefined ? null : v)).join(",")}]`;
  if (value && typeof value === "object")
    return `{${Object.entries(value)
      .filter(([, v]) => v !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .map(([k, v]) => `${JSON.stringify(k)}:${canonical(v)}`)
      .join(",")}}`;
  return JSON.stringify(value);
}

/** What a suite says, as a digest: the same for a file whose comments or key order changed. */
export const evalSuiteRevision = (suite: EvalSuite): string => `sha256:${sha256(canonical(suite))}`;

/** A judge's rubric, as a digest, for its grades to name. */
export const evalRubricRevision = (rubric: string): string => `sha256:${sha256(rubric)}`;
