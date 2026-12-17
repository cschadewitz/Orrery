/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): how a validation issue's path is
 * written for a person: keys joined by `.`, list positions in brackets, as `hooks.list[2].match.tool`.
 */
import { z } from "zod";

/** `segments` written as a path: `["hooks", "list", 2, "match"]` is `hooks.list[2].match`. */
export function formatHookIssuePath(segments: readonly PropertyKey[]): string {
  return segments.reduce<string>((path, segment) => {
    if (typeof segment === "number") return `${path}[${segment}]`;
    const key = typeof segment === "symbol" ? (segment.description ?? "") : segment;
    return path === "" ? key : `${path}.${key}`;
  }, "");
}

/**
 * Each issue of a schema's refusal as `{ path, message }`, paths written as above; `undefined`
 * when `error` is not a schema's refusal. Zod puts no input value in an issue, so neither does this.
 */
export function formatValidationIssues(error: unknown): { path: string; message: string }[] | undefined {
  if (!(error instanceof z.ZodError)) return undefined;
  return error.issues.map((issue) => ({ path: formatHookIssuePath(issue.path), message: issue.message }));
}
