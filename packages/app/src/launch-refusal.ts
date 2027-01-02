/**
 * Refusals of a launch the daemon recorded for good (#2682): `run.admit` hooks refused the run, or the ref
 * it was pinned to moved. They come as `recoverable-failure` like an admission that broke off, but the
 * daemon wrote that the reserved run is never created, so there is nothing to recover, and the next
 * launch is new work. Any other code stays unresolved.
 */
const FINAL: ReadonlySet<string> = new Set(["HOOK_REFUSED", "GIT_REF_MOVED"]);

export function finalRefusal(result: unknown): { code: string; message?: string } | undefined {
  const { state, failure } = Object(result) as { state?: unknown; failure?: { code?: unknown; message?: unknown } };
  if (state !== "recoverable-failure" || typeof failure?.code !== "string" || !FINAL.has(failure.code))
    return undefined;
  return { code: failure.code, ...(typeof failure.message === "string" ? { message: failure.message } : {}) };
}

/** What a person is told about one. The daemon's message names the gate, never what the hook itself wrote. */
export function refusalWords({ code, message }: { code: string; message?: string }): string {
  if (code !== "HOOK_REFUSED") return `The launch was refused and no run was created. ${message ?? ""}`.trim();
  return message === undefined
    ? "A run.admit hook refused this launch, or is not trusted yet, and no run was created. Hooks shows which."
    : `A hook refused this launch and no run was created: ${message}.`;
}
