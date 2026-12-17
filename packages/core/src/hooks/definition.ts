/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): one hook as an owner writes it, in any
 * scope (the daemon's configuration, a workflow, a node). This checks a definition on its own;
 * where definitions live, uniqueness of ids within a scope, program locations, trust and the
 * configuration version are checked where definitions are loaded (#1933). Defaults (timeout,
 * `payload: summary`, `enabled: true`, `onFailure: block`) are left unapplied, so the definition
 * stays as written.
 *
 * This version defines the `command`, `http`, `mcp` and `orrery` handlers (#1943 added the last two;
 * `tool-handlers.ts`). A definition names exactly one.
 */
import { z } from "zod";
import { EnvValueSchema, SecretRefSchema } from "../model/secrets.js";
import {
  HookEventsSchema,
  hookTimeoutSeconds,
  isHookFixedEvent,
  isHookGateEvent,
  type HookEventName,
} from "./events.js";
import { HookOnFailureSchema } from "./decision.js";
import { HOOK_LIMITS } from "./limits.js";
import { hookMatchSchema } from "./match.js";
import { HookPayloadModeSchema } from "./payloads.js";
import { HookMcpHandlerSchema, HookOrreryHandlerSchema, hookToolHandlerIssues } from "./tool-handlers.js";

/** The only `${…}` references a command's words may hold, resolved when the hook is trusted. */
export const HOOK_COMMAND_VARIABLES = ["ORRERY_HOOKS_DIR", "ORRERY_CONFIG_DIR"] as const;

const REFERENCE = /\$\{([^}]*)\}/g;
const word = z
  .string()
  .min(1)
  .max(4096)
  .superRefine((value, ctx) => {
    for (const [, name] of value.matchAll(REFERENCE))
      if (!(HOOK_COMMAND_VARIABLES as readonly string[]).includes(name!))
        ctx.addIssue({
          code: "custom",
          message: `only \${${HOOK_COMMAND_VARIABLES.join("} and ${")}} may be referenced; payload values are never interpolated`,
        });
    if (value.replace(REFERENCE, "").includes("${"))
      ctx.addIssue({ code: "custom", message: "an unterminated ${ reference" });
  });

const ABSOLUTE = /^(\/|[A-Za-z]:[\\/]|\$\{(ORRERY_HOOKS_DIR|ORRERY_CONFIG_DIR)\})/;

/** The shells a command may name. Without one, the program is executed directly with its arguments. */
export const HookShellSchema = z.enum(["sh", "bash", "pwsh", "powershell", "cmd"]);
export type HookShell = z.infer<typeof HookShellSchema>;

/** Windows scripts that are not executables: each runs only through one of these shells. */
const SCRIPT_SHELLS: Readonly<Record<string, readonly HookShell[]>> = {
  cmd: ["cmd"],
  bat: ["cmd"],
  ps1: ["pwsh", "powershell"],
};

/**
 * A program on the daemon's host. The payload goes to it on stdin only.
 *
 * - `program`: an absolute path, or one under `${ORRERY_HOOKS_DIR}` or `${ORRERY_CONFIG_DIR}`.
 * - `interpreter`: runs `program` as its script; an absolute path, or a bare name looked up on
 *   `PATH` when the hook is trusted.
 * - `shell`: the shell that runs `program` as its script, instead of an interpreter. A `.cmd` or
 *   `.bat` program needs `shell: cmd`, and a `.ps1` program `pwsh` or `powershell`.
 * - `args`: literal arguments after the program.
 */
export const HookCommandHandlerSchema = z
  .strictObject({
    program: word.refine((value) => ABSOLUTE.test(value), {
      error: "program is an absolute path, or one under ${ORRERY_HOOKS_DIR} or ${ORRERY_CONFIG_DIR}",
    }),
    interpreter: word
      .refine((value) => ABSOLUTE.test(value) || !/[\\/]/.test(value), {
        error: "interpreter is an absolute path or a bare name",
      })
      .optional(),
    shell: HookShellSchema.optional(),
    args: z.array(word).max(64).optional(),
  })
  .refine((value) => value.interpreter === undefined || value.shell === undefined, {
    error: "name an interpreter or a shell, not both",
  })
  .superRefine((value, ctx) => {
    const extension = /\.([A-Za-z0-9]+)$/.exec(value.program)?.[1]?.toLowerCase();
    const shells = extension ? SCRIPT_SHELLS[extension] : undefined;
    if (shells && (value.shell === undefined || !shells.includes(value.shell)))
      ctx.addIssue({
        code: "custom",
        path: ["shell"],
        message: `a .${extension} program runs only through shell: ${shells.join(" or ")}`,
      });
  });
export type HookCommandHandler = z.infer<typeof HookCommandHandlerSchema>;

const HEADER = /^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/;
/** Headers that frame the request: Orrery sets them (or Node does), never a hook. */
const FRAMING_HEADERS: ReadonlySet<string> = new Set([
  "host",
  "content-length",
  "content-type",
  "transfer-encoding",
  "connection",
  "keep-alive",
  "upgrade",
  "te",
  "trailer",
  "expect",
  "proxy-authorization",
  "proxy-connection",
]);
/** A literal header value: visible ASCII and spaces, no line break. */
const HEADER_VALUE = /^[\t\x20-\x7e]*$/;

/**
 * An HTTP endpoint the envelope is posted to; at a gate its 200 response body is the decision
 * (docs/hooks.md "The `http` handler's contract", #1942). The URL must also match
 * `hooks.http.allowedUrls`, and be https unless its host is loopback (`hookHttpUrlRefusal`), which
 * is checked where the configuration is validated and again at every send.
 */
export const HookHttpHandlerSchema = z.strictObject({
  url: z.url({ protocol: /^https?$/ }).refine(
    (url) => {
      const parsed = new URL(url);
      return parsed.username === "" && parsed.password === "";
    },
    { error: "a URL may not carry a user or password; send a credential in a header that names a secret" },
  ),
  /** Signs the body (HMAC-SHA256); the key is a secret reference, never a literal. */
  signingKey: SecretRefSchema.optional(),
  /**
   * Extra request headers: a literal or `{ secret: <id> }`. `Orrery-*` names are Orrery's own, and
   * the headers that frame the request are Node's; both are refused.
   */
  headers: z
    .record(
      z
        .string()
        .regex(HEADER, "a header name")
        .refine((name) => !name.toLowerCase().startsWith("orrery-"), { error: "Orrery-* headers are set by Orrery" })
        .refine((name) => !FRAMING_HEADERS.has(name.toLowerCase()), {
          error: "this header frames the request and is set by Orrery",
        }),
      z.union([
        z.string().max(8192).regex(HEADER_VALUE, "a header value is one line of visible ASCII"),
        SecretRefSchema,
      ]),
    )
    .refine((headers) => Object.keys(headers).length <= 32, { error: "at most 32 headers" })
    .refine(
      (headers) => new Set(Object.keys(headers).map((name) => name.toLowerCase())).size === Object.keys(headers).length,
      { error: "a header is named twice" },
    )
    .optional(),
});
export type HookHttpHandler = z.infer<typeof HookHttpHandlerSchema>;

const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** A hook id: kebab-case. */
export const HookIdSchema = z
  .string()
  .max(HOOK_LIMITS.idChars)
  .regex(/^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/, "a hook id is kebab-case");

/** The handler kinds a definition may name, exactly one of. */
export const HOOK_HANDLER_KINDS = ["command", "http", "mcp", "orrery"] as const;
export type HookHandlerKind = (typeof HOOK_HANDLER_KINDS)[number];

/** The one handler kind `definition` names. */
export function hookHandlerKind(definition: {
  readonly command?: unknown;
  readonly http?: unknown;
  readonly mcp?: unknown;
  readonly orrery?: unknown;
}): HookHandlerKind {
  if (definition.command !== undefined) return "command";
  if (definition.http !== undefined) return "http";
  if (definition.mcp !== undefined) return "mcp";
  return "orrery";
}

export const HookDefinitionSchema = z
  .strictObject({
    id: HookIdSchema,
    /** One event, or several. A matcher must be valid for every one. */
    event: HookEventsSchema,
    /** Validated against each named event's matcher (`hookMatchSchema`). */
    match: z.record(z.string(), z.unknown()).optional(),
    command: HookCommandHandlerSchema.optional(),
    http: HookHttpHandlerSchema.optional(),
    /** A tool on a catalog MCP server granted to the trusting principal (#1943). */
    mcp: HookMcpHandlerSchema.optional(),
    /** A tool of the operator registry, called as the trusting principal (#1943). */
    orrery: HookOrreryHandlerSchema.optional(),
    /** Whole seconds, within every named event's bound (`hookTimeoutSeconds`). */
    timeout: z.number().int().positive().optional(),
    /** Gates other than `tool.pre` and `permission.request` only. */
    onFailure: HookOnFailureSchema.optional(),
    /** `full` adds prompt, tool output and note text and absolute paths outside the workspace. */
    payload: HookPayloadModeSchema.optional(),
    /** Variables added to the hook's environment: literal, or `{ secret: <id> }`. */
    env: z
      .record(
        z
          .string()
          .regex(ENV_NAME, "an environment variable name")
          .refine((name) => !name.toUpperCase().startsWith("ORRERY_"), {
            error: "ORRERY_* variables are set by Orrery",
          }),
        EnvValueSchema,
      )
      .optional(),
    enabled: z.boolean().optional(),
    /**
     * `tool.pre` only: refuse a session unless its configuration shows this hook every class of tool
     * call or proves the class absent (`TOOL_CALL_CLASSES` in `@orrery/agents`; docs/hooks.md).
     */
    coverage: z.literal("required").optional(),
  })
  .superRefine((hook, ctx) => {
    const events: readonly HookEventName[] = Array.isArray(hook.event) ? hook.event : [hook.event];
    if (new Set(events).size !== events.length)
      ctx.addIssue({ code: "custom", path: ["event"], message: "an event is named twice" });
    const handlers = HOOK_HANDLER_KINDS.filter((key) => hook[key] !== undefined);
    if (handlers.length !== 1)
      ctx.addIssue({
        code: "custom",
        path: [],
        message: handlers.length ? "name exactly one handler" : "a hook needs a handler: command, http, mcp or orrery",
      });
    const tool = hook.mcp
      ? ({ kind: "mcp", value: hook.mcp } as const)
      : hook.orrery
        ? ({ kind: "orrery", value: hook.orrery } as const)
        : undefined;
    if (tool)
      for (const issue of hookToolHandlerIssues(events, tool))
        ctx.addIssue({ code: "custom", path: issue.path, message: issue.message });
    for (const event of events) {
      const match = hookMatchSchema(event).safeParse(hook.match ?? {});
      if (!match.success)
        for (const issue of match.error.issues)
          ctx.addIssue({ code: "custom", path: ["match", ...issue.path], message: `${event}: ${issue.message}` });
      const { max } = hookTimeoutSeconds(event);
      if (hook.timeout !== undefined && hook.timeout > max)
        ctx.addIssue({ code: "custom", path: ["timeout"], message: `${event} allows at most ${max} seconds` });
      if (hook.onFailure !== undefined && (!isHookGateEvent(event) || isHookFixedEvent(event)))
        ctx.addIssue({
          code: "custom",
          path: ["onFailure"],
          message: isHookGateEvent(event)
            ? `${event} has a fixed failure outcome`
            : `${event} is an observe event; its hooks never block`,
        });
      if (hook.coverage !== undefined && event !== "tool.pre")
        ctx.addIssue({
          code: "custom",
          path: ["coverage"],
          message: `coverage applies to tool.pre only, not ${event}`,
        });
    }
  });
export type HookDefinition = z.infer<typeof HookDefinitionSchema>;
