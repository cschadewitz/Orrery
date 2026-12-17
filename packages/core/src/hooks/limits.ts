/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the fixed bounds of the hook contract.
 * The schemas in this folder enforce the ones that describe a value; the rest bound what the
 * runner, the envelope builder and the dispatcher do, and are here so every later piece reads one
 * number. Nothing reads them at run time yet.
 */
import { TOOL_BODY_MAX_CHARS } from "../events/events.js";

export const HOOK_LIMITS = {
  /** The most characters of one text field in an envelope; the run log's bound for a tool body. */
  textChars: TOOL_BODY_MAX_CHARS,
  /** An envelope's most UTF-8 bytes, and with `payload: full`. */
  envelopeBytes: 64 * 1024,
  envelopeFullBytes: 1024 * 1024,
  /** The most bytes of a command hook's stdout; more is a failure. */
  stdoutBytes: 64 * 1024,
  /** The most bytes of an `http` hook's response body (#1942); more is a failure. */
  responseBytes: 64 * 1024,
  /** The characters of stderr kept as an exit-2 reason. */
  stderrChars: 2_000,
  /** A decision's `reason`, in characters. */
  reasonChars: 2_000,
  /** A `prompt.pre` decision's `context`, in UTF-8 bytes; also the total over every hook at one gate. */
  contextBytes: 4 * 1024,
  /** A `permission.request` decision's `note`, in characters. */
  noteChars: 500,
  /** The most hooks that run for one gate. */
  hooksPerGate: 8,
  /** A matcher: characters in one pattern, and patterns in one list. */
  matchPatternChars: 256,
  matchListEntries: 64,
  /** A hook id, in characters. */
  idChars: 64,
} as const;

/** Timeouts in whole seconds, by the kind of event a hook names. */
export const HOOK_TIMEOUT_SECONDS = {
  /** `tool.pre` and `permission.request`. */
  security: { default: 5, max: 30 },
  /** Every other gate. */
  gate: { default: 30, max: 600 },
  /** Every observe event. */
  observe: { default: 30, max: 600 },
} as const;
