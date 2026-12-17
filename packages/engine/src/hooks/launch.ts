/**
 * Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Trust"): the checks a command hook passes
 * at the moment it is launched, after any earlier check, every attempt.
 *
 * 1. **Trust**: `HookTrustStore.check` reads the store afresh, so a revocation or an edited
 *    definition or program reaches this attempt. Only a `trusted` answer goes on, and only the
 *    pinned copy it names, with the digest it was trusted with, is what runs: never the file the
 *    definition points to.
 * 2. **Writable roots, now**: the program's real path (where the definition points now) and the
 *    interpreter's must lie outside every directory agents can write at this moment, as the caller
 *    resolves them for the event's run: the configuration's roots and every live session's,
 *    directories a session added included. Loading a configuration checks its own roots; that is
 *    a preflight, and a session may since have added a directory that holds the program. A root
 *    whose real path cannot be found is refused rather than assumed elsewhere.
 *
 * Any refusal is a skip with a fixed reason; nothing here reads a file's content but the trust
 * store's own reads.
 */
import {
  expandHookWord,
  HookPathError,
  hookPathContains,
  hookPathRules,
  hookRealPath,
  type DeclaredHook,
  type HookCommandVariables,
  type HookPathRules,
  type HookRefusedRoot,
  type RealPathOf,
} from "@orrery/core";
import type { PinnedHookProgram } from "@orrery/agents";
import type { HookSkipReason, HookTrustStore } from "@orrery/store";

export interface HookLaunchOptions {
  readonly trust: Pick<HookTrustStore, "check">;
  readonly variables: HookCommandVariables;
  /** Every directory agents can write now for the event's run, asked at this launch. */
  readonly roots: () => Promise<readonly HookRefusedRoot[]>;
  readonly rules?: HookPathRules | undefined;
  readonly realPathOf?: RealPathOf | undefined;
}

export type HookLaunch =
  | { readonly ok: true; readonly program: PinnedHookProgram; readonly interpreter?: string | undefined }
  | { readonly ok: false; readonly skip: HookSkipReason }
  /** The check itself failed (an error, not an answer). */
  | { readonly ok: false; readonly failure: "trust-check-failed" };

/** What `hook`'s command may launch now, or why it may not. */
export async function hookLaunch(hook: DeclaredHook, options: HookLaunchOptions): Promise<HookLaunch> {
  const command = hook.definition.command;
  if (!command) return { ok: false, skip: "handler-unavailable" };
  let check;
  try {
    check = await options.trust.check(hook, options.variables);
  } catch {
    return { ok: false, failure: "trust-check-failed" };
  }
  if (!check.trusted) return { ok: false, skip: check.reason };
  if (check.program === undefined || check.programDigest === undefined)
    return { ok: false, skip: "definition-changed" };
  const rules = options.rules ?? hookPathRules();
  const resolve = (path: string) => hookRealPath(path, rules, options.realPathOf);
  try {
    const paths = [await resolve(expandHookWord(command.program, options.variables))];
    if (check.interpreter !== undefined) paths.push(await resolve(check.interpreter));
    for (const root of await options.roots()) {
      const real = await resolve(root.path);
      if (paths.some((path) => hookPathContains(real, path, rules)))
        return { ok: false, skip: "program-in-writable-root" };
    }
  } catch (error) {
    if (error instanceof HookPathError) return { ok: false, skip: "program-in-writable-root" };
    return { ok: false, failure: "trust-check-failed" };
  }
  return {
    ok: true,
    program: { path: check.program, digest: check.programDigest },
    ...(check.interpreter !== undefined ? { interpreter: check.interpreter } : {}),
  };
}
