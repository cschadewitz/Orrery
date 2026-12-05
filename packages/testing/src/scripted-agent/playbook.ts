/**
 * Playbook for the scripted agent: what to write for each artifact kind it is
 * asked to deliver. Entries are consumed in order per kind across prompts (the
 * last one repeats), which lets a test model "reviewer asks for changes, then
 * approves" without any LLM.
 */
import { SessionConfigOptionSchema } from "@orrery/core";
import { z } from "zod";

export const PlaybookEntrySchema = z.object({
  /** Front-matter data; merged into the artifact's YAML header. */
  data: z.record(z.string(), z.unknown()).optional(),
  /**
   * Markdown body. Supports {kind}, {path}, {n} (1-based occurrence), {prompt} and {extract}
   * placeholders, and {env:NAME}: the agent process's environment variable (empty when unset).
   */
  body: z.string().optional(),
  /** Full raw content (overrides data/body). */
  content: z.string().optional(),
  /** Do not write the file (simulates a missing deliverable). */
  skip: z.boolean().default(false),
  /** Text the agent "says" before writing; the same placeholders as `body`. */
  say: z.string().optional(),
  /**
   * A regular expression run on the prompt; `{extract}` is its first capture group (empty when
   * it does not match). Lets a test have the agent repeat one part of its task on its own.
   */
  extract: z.string().optional(),
  /** Ask the client for permission before writing (exercises the permission path). */
  askPermission: z.boolean().default(false),
  /** Stable source path to ask about independently of the attempt-specific report path. */
  permissionPath: z.string().optional(),
  /**
   * Ask the client a question before writing (#1133, #1169): an ACP `elicitation/create` with
   * this message and schema (mode `form` unless given). What came back, as JSON, is the
   * `{answer}` placeholder; a refused request is `error:<code>`.
   */
  elicit: z
    .object({
      message: z.string(),
      mode: z.string().optional(),
      url: z.string().optional(),
      requestedSchema: z.record(z.string(), z.unknown()).optional(),
    })
    .optional(),
  /** Return this stop reason instead of end_turn. */
  stopReason: z.enum(["end_turn", "max_tokens", "max_turn_requests", "refusal", "cancelled"]).optional(),
  delayMs: z.number().int().nonnegative().optional(),
  /** Never finish the turn and ignore `session/cancel` (simulates a wedged agent). */
  hang: z.boolean().default(false),
  /**
   * Change one of the session's own config options during the turn and announce it with an
   * unsolicited `config_option_update` (simulates an agent switching model by itself).
   */
  setConfig: z.object({ configId: z.string(), value: z.union([z.string(), z.boolean()]) }).optional(),
});
export type PlaybookEntry = z.infer<typeof PlaybookEntrySchema>;

export const PlaybookSchema = z.object({
  kinds: z.record(z.string(), z.array(PlaybookEntrySchema)).default({}),
  default: PlaybookEntrySchema.default({ skip: false, askPermission: false, hang: false }),
  /** Text emitted at the start of every turn. */
  greeting: z.string().default("Scripted agent: reading deliverables."),
  /** Sleep between updates to mimic streaming. */
  delayMs: z.number().int().nonnegative().default(0),
  /**
   * Session config options advertised in `session/new` (a model list, a mode, …). Each session
   * gets its own copy; `session/set_config_option` updates that copy's `currentValue`.
   */
  configOptions: z.array(SessionConfigOptionSchema).optional(),
});
export type Playbook = z.infer<typeof PlaybookSchema>;
/** What callers write (defaults optional). */
export type PlaybookInput = z.input<typeof PlaybookSchema>;

export function parsePlaybook(raw: unknown): Playbook {
  return PlaybookSchema.parse(raw ?? {});
}
