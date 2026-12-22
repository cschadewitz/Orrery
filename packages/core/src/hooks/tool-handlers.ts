/**
 * Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): the two
 * handlers that call a tool instead of running a program or posting the envelope.
 *
 * - `mcp` calls one tool on one server of the `capabilities` catalog. The server must be in the
 *   catalog (checked where the configuration is validated), granted to the principal that trusts
 *   the hook (checked when it is trusted) and granted again at every call.
 * - `orrery` calls one tool of the shared operator registry (`OPERATOR_TOOLS` in
 *   `@orrery/protocol`) as the principal that trusted the hook: a `read` tool, or `cancel_run` or
 *   `pause` on the run that triggered the hook and no other. Any other tool is refused here, by
 *   name, so it is refused wherever a definition is parsed.
 *
 * **Input is a fixed template.** A tool's arguments are a flat object whose values are literals
 * written in the definition or `{ field: <name> }`, which takes one of `HOOK_TEMPLATE_FIELDS` from
 * the delivery's envelope as `buildHookEnvelope` made it (redacted and bounded). A field's value
 * replaces the whole argument; nothing is interpolated into a string, so no text a run, an agent
 * or a hook wrote can reach anything that is executed. The template's fields are ids, names,
 * numbers and times only: never a payload field. The template is part of the definition, so the
 * trust hash covers it with the server or tool.
 *
 * Core cannot read `@orrery/protocol`, which depends on it, so the registry's read tools are listed
 * here by name; `packages/protocol/test/hooks-tool-handlers-1943.test.ts` holds the list equal to
 * the registry's `read` tools and fails when a listed tool changes effect.
 */
import { z } from "zod";
import { CapabilityIdSchema, type CapabilitiesConfig } from "../model/capabilities.js";
import { HOOK_EVENT_CONTEXT, type HookEventName } from "./events.js";

/**
 * The envelope fields a template may take, by path. Ids, names, numbers and times only: none of
 * them can hold text a run, an agent or a person wrote.
 */
export const HOOK_TEMPLATE_FIELDS = [
  "hookId",
  "event",
  "deliveryId",
  "redelivery",
  "at",
  "daemon.instanceId",
  "daemon.workspaceId",
  "run.id",
  "run.rootRunId",
  "run.workflowId",
  "run.workflowVersion",
  "step.id",
  "step.nodeId",
  "step.nodeType",
  "step.attempt",
  "step.agentId",
  "step.hostId",
] as const;
export type HookTemplateField = (typeof HOOK_TEMPLATE_FIELDS)[number];

/** Bounds of a template. */
export const HOOK_TEMPLATE_LIMITS = {
  /** Arguments in one template. */
  keys: 32,
  /** Characters of one literal string. */
  literalChars: 1_024,
} as const;

const ARGUMENT = /^[A-Za-z_][A-Za-z0-9_]{0,63}$/;

/** One argument's value: a literal, or one envelope field taken whole. */
export const HookTemplateValueSchema = z.union([
  z.strictObject({ field: z.enum(HOOK_TEMPLATE_FIELDS) }),
  z
    .string()
    .max(HOOK_TEMPLATE_LIMITS.literalChars)
    .refine((value) => !value.includes("${") && !value.includes("{{"), {
      error: "a literal is used as written: nothing is interpolated; take an envelope field with { field: <name> }",
    }),
  z.number().finite(),
  z.boolean(),
  z.null(),
]);
export type HookTemplateValue = z.infer<typeof HookTemplateValueSchema>;

/** A tool's arguments: a flat object of literals and envelope fields. */
export const HookTemplateSchema = z
  .record(z.string().regex(ARGUMENT, "an argument name"), HookTemplateValueSchema)
  .refine((template) => Object.keys(template).length <= HOOK_TEMPLATE_LIMITS.keys, {
    error: `at most ${HOOK_TEMPLATE_LIMITS.keys} arguments`,
  });
export type HookTemplate = z.infer<typeof HookTemplateSchema>;

/** A tool name on an MCP server: what the server lists, bounded and code-shaped. */
const McpToolNameSchema = z.string().regex(/^[A-Za-z0-9_.-]{1,128}$/, "an MCP tool name");

/**
 * Call `tool` on catalog server `server` with `input`. The server is a `capabilities.mcpServers`
 * id; it must be granted (`capabilities.use`) to the principal that trusts the hook, and again at
 * every call.
 */
export const HookMcpHandlerSchema = z.strictObject({
  server: CapabilityIdSchema,
  tool: McpToolNameSchema,
  input: HookTemplateSchema.optional(),
});
export type HookMcpHandler = z.infer<typeof HookMcpHandlerSchema>;

/**
 * The operator registry's `read` tools for every audience, by name (`OPERATOR_TOOLS`, `effect:
 * "read"`, `audience: "all"`), but those in `HOOK_ORRERY_WITHHELD_READ_TOOLS`. An `orrery` hook
 * may call any of them. Coordinator-only reads (the
 * peer inbox and its acknowledgement, #1890) are never a hook's: a hook is not a coordinator thread,
 * and peer message bodies never reach a hook.
 */
export const HOOK_ORRERY_READ_TOOLS = [
  "get_daemon_resources",
  "discover_orrery",
  "list_daemons",
  "list_runs",
  "list_steps",
  "list_children",
  "get_events",
  "list_approvals",
  "list_artifacts",
  "list_workflows",
  "get_workflow_graph",
  "list_requests",
  "list_work_items",
  "get_run_provenance",
  "list_launch_choices",
  "list_agents",
  "get_plan",
  "get_schedule",
  "get_configuration_status",
  "preflight_launch",
  "get_artifact",
  "get_workflow_draft",
  "get_dry_run_report",
  "get_agent_session",
  "get_admission",
  "get_continuation",
] as const;

/**
 * Registry reads for every audience that an `orrery` hook may still not call: the agent-designed
 * UI tools (#1973, and the comments on a view, #1974), and the keyed-command lookup (#474). A trusted hook reading saved view
 * definitions is a cross-feature choice of its own, not made when agent-designed UI landed; the
 * operator path keeps the tools.
 */
export const HOOK_ORRERY_WITHHELD_READ_TOOLS = [
  "get_ui_catalog",
  "validate_ui_view",
  "list_ui_views",
  "get_ui_view",
  "get_ui_feedback",
  // The keyed-command lookup (#474, held feature/mobile-companion): whether a hook may read
  // command receipts is a choice for when that branch lands, not made by the main sync.
  "get_command_status",
] as const;

/**
 * The only tools with an effect an `orrery` hook may call, and only on the run that triggered it.
 * `pause` is named by the design; the registry has no such tool yet, so a definition naming it is
 * refused until one exists (`hookOrreryToolRefusal`).
 */
export const HOOK_ORRERY_RUN_TOOLS = ["cancel_run", "pause"] as const;

/** The run tools the registry has today. */
const AVAILABLE_RUN_TOOLS: ReadonlySet<string> = new Set(["cancel_run"]);
const READ_TOOLS: ReadonlySet<string> = new Set(HOOK_ORRERY_READ_TOOLS);

/** How an `orrery` hook's tool may be called: a read, or a run tool bound to the triggering run. */
export type HookOrreryToolKind = "read" | "run";

/** The kind of `tool` as an `orrery` hook may call it, or `undefined` when it may not. */
export function hookOrreryToolKind(tool: string): HookOrreryToolKind | undefined {
  if (READ_TOOLS.has(tool)) return "read";
  if (AVAILABLE_RUN_TOOLS.has(tool)) return "run";
  return undefined;
}

/** Why an `orrery` hook may not call `tool`, or `undefined` when it may. */
export function hookOrreryToolRefusal(tool: string): string | undefined {
  if (hookOrreryToolKind(tool)) return undefined;
  if ((HOOK_ORRERY_RUN_TOOLS as readonly string[]).includes(tool))
    return `'${tool}' is not in this daemon's operator registry yet`;
  return `an orrery hook calls only a read tool, or cancel_run or pause on the run that triggered it; '${tool}' is neither`;
}

/** Arguments Orrery fills in for an `orrery` hook, never a template: the daemon targeted. */
export const HOOK_ORRERY_FILLED_ARGUMENTS = ["target"] as const;

/**
 * Call `tool` from the operator registry as the principal that trusted the hook. `runId`, when a
 * tool takes one, may only be the triggering run: `{ field: "run.id" }`. A run tool is given it
 * whether the template names it or not.
 */
export const HookOrreryHandlerSchema = z
  .strictObject({
    tool: z
      .string()
      .regex(/^[a-z][a-z0-9_]{0,63}$/, "an operator tool name")
      .superRefine((tool, ctx) => {
        const refusal = hookOrreryToolRefusal(tool);
        if (refusal) ctx.addIssue({ code: "custom", message: refusal });
      }),
    input: HookTemplateSchema.optional(),
  })
  .superRefine((handler, ctx) => {
    for (const [key, value] of Object.entries(handler.input ?? {})) {
      if ((HOOK_ORRERY_FILLED_ARGUMENTS as readonly string[]).includes(key))
        ctx.addIssue({ code: "custom", path: ["input", key], message: `Orrery fills in '${key}'` });
      if (key === "runId" && !(typeof value === "object" && value !== null && value.field === "run.id"))
        ctx.addIssue({
          code: "custom",
          path: ["input", key],
          message: "an orrery hook acts only on the run that triggered it: runId is { field: run.id } or absent",
        });
      // Another run's id is never an argument of an orrery hook, under any name.
      if (typeof value === "object" && value !== null && value.field === "run.rootRunId")
        ctx.addIssue({
          code: "custom",
          path: ["input", key],
          message: "an orrery hook acts only on the run that triggered it, not its root run",
        });
    }
  });
export type HookOrreryHandler = z.infer<typeof HookOrreryHandlerSchema>;

/** The envelope fields `template` takes. */
export function hookTemplateFields(template: HookTemplate | undefined): HookTemplateField[] {
  const fields: HookTemplateField[] = [];
  for (const value of Object.values(template ?? {}))
    if (typeof value === "object" && value !== null) fields.push(value.field);
  return fields;
}

/** Whether `event`'s envelope can hold `field`: never, sometimes, or always. */
export function hookTemplateFieldPresence(
  event: HookEventName,
  field: HookTemplateField,
): "always" | "sometimes" | "never" {
  const dot = field.indexOf(".");
  const part = dot < 0 ? undefined : field.slice(0, dot);
  if (part !== "run" && part !== "step") return "always";
  const presence = HOOK_EVENT_CONTEXT[event][part];
  if (presence === "absent") return "never";
  // An optional field of the step (its agent and host) may be absent even where the step is present.
  if (presence === "optional" || field === "step.agentId" || field === "step.hostId") return "sometimes";
  return "always";
}

/** Whether `event` happens inside a run that exists: what a run tool acts on. */
export function hookEventHasRun(event: HookEventName): boolean {
  return event !== "run.admit" && HOOK_EVENT_CONTEXT[event].run === "required";
}

/**
 * The definition-level checks of a tool handler against the events it names, as issues with paths
 * below the definition: a template field an event never has, and a run tool on an event outside a
 * run (or on `run.admit`, whose run does not exist yet).
 */
export function hookToolHandlerIssues(
  events: readonly HookEventName[],
  handler:
    | { readonly kind: "mcp"; readonly value: HookMcpHandler }
    | { readonly kind: "orrery"; readonly value: HookOrreryHandler },
): { path: (string | number)[]; message: string }[] {
  const issues: { path: (string | number)[]; message: string }[] = [];
  for (const [key, value] of Object.entries(handler.value.input ?? {})) {
    if (typeof value !== "object" || value === null) continue;
    for (const event of events)
      if (hookTemplateFieldPresence(event, value.field) === "never")
        issues.push({ path: [handler.kind, "input", key], message: `${event} has no ${value.field}` });
  }
  if (handler.kind === "orrery" && hookOrreryToolKind(handler.value.tool) === "run")
    for (const event of events)
      if (!hookEventHasRun(event))
        issues.push({
          path: ["orrery", "tool"],
          message: `${handler.value.tool} acts on the run that triggered the hook, and ${event} has no run to act on`,
        });
  return issues;
}

/** A template resolved against an envelope, or the first field it needed and did not find. */
export type HookTemplateResolution =
  | { readonly ok: true; readonly input: Record<string, string | number | boolean | null> }
  | { readonly ok: false; readonly field: HookTemplateField };

/**
 * `template` resolved against `envelope` (the deliverable envelope's parsed JSON). A field's value
 * is taken whole, and only when it is a string, number or boolean; anything else is missing.
 */
export function resolveHookTemplate(
  template: HookTemplate | undefined,
  envelope: Readonly<Record<string, unknown>>,
): HookTemplateResolution {
  const input: Record<string, string | number | boolean | null> = {};
  for (const [key, value] of Object.entries(template ?? {})) {
    if (typeof value !== "object" || value === null) {
      input[key] = value;
      continue;
    }
    let at: unknown = envelope;
    for (const part of value.field.split(".")) {
      at =
        at !== null && typeof at === "object" && Object.hasOwn(at, part)
          ? (at as Record<string, unknown>)[part]
          : undefined;
    }
    if (typeof at !== "string" && typeof at !== "number" && typeof at !== "boolean")
      return { ok: false, field: value.field };
    input[key] = at;
  }
  return { ok: true, input };
}

/**
 * Why an `mcp` hook's `server` cannot be called, or `undefined`: it must be a server of the
 * configuration's capability catalog (`capabilities.mcpServers`). Whether the trusting principal is
 * granted it is checked when the hook is trusted and again at every call.
 */
export function hookMcpServerIssue(server: string, catalog: CapabilitiesConfig | undefined): string | undefined {
  return catalog && Object.hasOwn(catalog.mcpServers, server)
    ? undefined
    : `no MCP server '${server}' is in the capability catalog (capabilities.mcpServers)`;
}
