/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the `hooks:` section of
 * `orrery.config.yaml`. `sources` says which scopes' hooks run; `limits` bounds the dispatcher;
 * `http.allowedUrls` is the allow-list the `http` handler (#1942) checks a hook's URL against;
 * `list` holds the daemon's own hooks. Every object is strict, so a misspelt key is refused
 * rather than dropped. Defaults are left unapplied, so the section stays as written; readers take
 * them from `HOOK_CONFIG_DEFAULTS`.
 *
 * The configuration's version, the experimental flag and secret references are checked by
 * `OrreryConfigSchema` (`config.ts`), which sees the whole file.
 */
import { z } from "zod";
import { HOOK_SCOPES, hookListSchema, type HookScope } from "./scope.js";

/** A scope `hooks.sources` may list. `repo` is held for repository hook files, not built yet. */
export const HookSourceSchema = z.enum(HOOK_SCOPES, {
  error: (issue) =>
    issue.input === "repo"
      ? "repository hook files (repo) are not available yet"
      : `a hook source is one of: ${HOOK_SCOPES.join(", ")}`,
});

/** What an absent setting means. */
export const HOOK_CONFIG_DEFAULTS = {
  sources: HOOK_SCOPES,
  limits: { maxConcurrent: 16, queuePerHook: 1000, retainDays: 30 },
} as const satisfies { sources: readonly HookScope[]; limits: Record<string, number> };

/**
 * An allowed URL: `http://` or `https://`, then any characters but whitespace, with `*` standing
 * for any run of characters. With each `*` replaced by a letter it must parse as a URL. How a
 * hook's URL is matched against it is the `http` handler's (#1942).
 */
export const HookUrlPatternSchema = z
  .string()
  .min(1)
  .max(2048)
  .refine((pattern) => /^https?:\/\/\S+$/.test(pattern) && URL.canParse(pattern.replaceAll("*", "x")), {
    error: "an allowed URL is http:// or https:// followed by a URL, with * for any run of characters",
  });

export const HooksConfigSchema = z.strictObject({
  /** The scopes whose hooks run, each at most once. Default: every scope. */
  sources: z
    .array(HookSourceSchema)
    .refine((sources) => new Set(sources).size === sources.length, { error: "a source is listed twice" })
    .optional(),
  limits: z
    .strictObject({
      /** Hook processes running at once in this daemon. */
      maxConcurrent: z.number().int().positive().optional(),
      /** Pending observe deliveries per hook before new ones are recorded as skipped. */
      queuePerHook: z.number().int().positive().optional(),
      /** Days a hook's delivery records are kept. */
      retainDays: z.number().int().positive().optional(),
    })
    .optional(),
  http: z
    .strictObject({
      /** The URLs an `http` hook may post to. Nothing is allowed when absent or empty. */
      allowedUrls: z.array(HookUrlPatternSchema).optional(),
    })
    .optional(),
  /** The daemon's own hooks. */
  list: hookListSchema("daemon").optional(),
});
export type HooksConfig = z.infer<typeof HooksConfigSchema>;

/** The scopes whose hooks run under `hooks`. */
export function hookSources(hooks: HooksConfig | undefined): readonly HookScope[] {
  return hooks?.sources ?? HOOK_CONFIG_DEFAULTS.sources;
}
