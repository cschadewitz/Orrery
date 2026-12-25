/**
 * What Settings › Hooks shows (#1946, experimental flag `hooks`, docs/hooks.md), in a plain module
 * with a plain test, like `attention/memory-review.ts`.
 *
 * Everything here is what the daemon said, in Orrery's words: a hook's reference and id, its
 * scope, the events it names, its matcher as declared, its handler's kind, its trust state and its
 * last delivery's state and fixed reason code. A `HookView` carries no program, arguments,
 * environment, address or output, and nothing here reaches for one. The trust review (definition
 * digest, program path and digest, interpreter path) is shown only while a person reviews it.
 *
 * **What is offered is what the daemon lists.** The flag lives on the daemon: with it off, none of
 * the hook methods is in `hello.methods` and the section is not drawn at all. With it on, each act
 * is offered only when the daemon lists its method, which it does only for a caller holding the
 * `hooks.trust` permission (the owner) and never on a `--read-only` daemon. And each needs the
 * protocol minor that added it, so a daemon that names a method this app reads differently is
 * not asked.
 */
import type { RunStatus } from "@orrery/design";
import { sameValue } from "../config/configuration-adapter.js";
import { isObject } from "../config/structured-form/collection-model.js";
import { counted } from "../ui/count.js";
import {
  HOOK_REFUSAL_REASONS,
  HOOK_UNTRUSTED_REASONS,
  HOOKS_DELIVERIES_RETRY_METHOD,
  HOOKS_LIST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  HOOKS_TRUST_METHOD,
  type HookLastOutcome,
  type HookTrustReviewView,
  type HookTrustView,
  type HookView,
  type ProtocolError,
} from "@orrery/protocol";

/** The protocol minor (major 2) each hook method arrived in. */
export const HOOK_METHOD_MINOR = {
  [HOOKS_LIST_METHOD]: 130,
  [HOOKS_TRUST_METHOD]: 132,
  [HOOKS_REVOKE_METHOD]: 132,
  [HOOKS_TEST_METHOD]: 133,
  [HOOKS_DELIVERIES_RETRY_METHOD]: 134,
} as const;

/** `"2.134"` to `{ major, minor }`, or undefined when it is not one. */
function parseProtocol(text: string | undefined): { major: number; minor: number } | undefined {
  if (text === undefined) return undefined;
  const [major, minor] = text.split(".").map(Number);
  if (major === undefined || minor === undefined || Number.isNaN(major) || Number.isNaN(minor)) return undefined;
  return { major, minor };
}

/** Whether a daemon speaking `protocol` has the minor `method` arrived in. */
export function protocolHas(protocol: string | undefined, method: keyof typeof HOOK_METHOD_MINOR): boolean {
  const version = parseProtocol(protocol);
  if (version === undefined) return false;
  return version.major > 2 || (version.major === 2 && version.minor >= HOOK_METHOD_MINOR[method]);
}

export interface HookSupport {
  /** `hooks.list`: the section is drawn at all. */
  read: boolean;
  /** `hooks.trust`: review, then trust exactly what was reviewed. */
  trust: boolean;
  /** `hooks.revoke`. */
  revoke: boolean;
  /** `hooks.test`: the daemon offers test runs. The app runs none itself; it says where to. */
  test: boolean;
  /** `hooks.deliveries.retry`: a failed last delivery with an attempt left can be retried. */
  retry: boolean;
}

/** What this daemon offers this caller, from its protocol and `hello.methods`. */
export function hookSupport(connection: { methods: readonly string[]; versions?: { daemon: string } }): HookSupport {
  const daemon = connection.versions?.daemon;
  const has = (method: keyof typeof HOOK_METHOD_MINOR): boolean =>
    connection.methods.includes(method) && protocolHas(daemon, method);
  const read = has(HOOKS_LIST_METHOD);
  return {
    read,
    trust: read && has(HOOKS_TRUST_METHOD),
    revoke: read && has(HOOKS_REVOKE_METHOD),
    test: read && has(HOOKS_TEST_METHOD),
    retry: read && has(HOOKS_DELIVERIES_RETRY_METHOD),
  };
}

/**
 * Said under the heading when this caller cannot trust or revoke: the daemon decides that, and
 * the app says which of its reasons applies rather than drawing controls that would be refused.
 */
export function actsNote(support: HookSupport, writable: { can: boolean; reason?: string }): string | undefined {
  if (support.trust && support.revoke) return undefined;
  if (!writable.can && writable.reason) return `Trust and revoke are unavailable: ${writable.reason}.`;
  return "Trusting and revoking hooks needs the hooks.trust permission, which only the owner holds. You can see each hook and its trust here; the owner trusts or revokes it.";
}

/** Said about testing: the app never runs a hook, and some daemons do not either. */
export function testNote(support: HookSupport): string {
  return support.test
    ? "To try a hook against an event, use orrery hooks test on the daemon's host. A test runs the real program."
    : "This daemon does not offer hook tests (hooks.test): it cannot check every directory agents can write before running one.";
}

/** Hooks grouped by event, in the order the daemon listed them. A hook naming two events is in both. */
export function groupByEvent(hooks: readonly HookView[]): { event: string; hooks: HookView[] }[] {
  const groups = new Map<string, HookView[]>();
  for (const hook of hooks)
    for (const event of hook.events) {
      const group = groups.get(event);
      if (group) group.push(hook);
      else groups.set(event, [hook]);
    }
  return [...groups].map(([event, list]) => ({ event, hooks: list }));
}

/** A row's identity: the event group it is in and the hook. */
export const hookRowKey = (event: string, hookRef: string): string => `${event} ${hookRef}`;

const UNTRUSTED_WORDS: Readonly<Record<(typeof HOOK_UNTRUSTED_REASONS)[number], string>> = {
  untrusted: "never trusted, or revoked",
  "definition-changed": "its definition changed since it was trusted",
  "program-moved": "its program moved since it was trusted",
  "program-changed": "its program changed since it was trusted",
  "program-unreadable": "its program cannot be read",
  "pinned-copy-damaged": "its pinned copy is damaged",
};

/** The trust chip's word. */
export function trustWord(trust: HookTrustView): string {
  switch (trust.state) {
    case "trusted":
      return "trusted";
    case "untrusted":
      return "not trusted";
    case "unknown":
      return "trust unknown";
  }
}

/** One sentence on a hook's trust, for under its row. */
export function trustLine(hook: Pick<HookView, "trust" | "enabled" | "counted">): string {
  const runs = !hook.enabled
    ? " It is disabled in its definition, so it does not run."
    : !hook.counted
      ? " Its scope is not one hooks.sources counts, so it does not run."
      : "";
  switch (hook.trust.state) {
    case "trusted":
      return `Trusted.${runs}`;
    case "untrusted":
      return `Not trusted: ${UNTRUSTED_WORDS[hook.trust.reason] ?? "the trust store refused it"}. It does not run until the owner trusts it.${runs}`;
    case "unknown":
      return `The trust store could not be read, so it does not run.${runs}`;
  }
}

/**
 * Whether a hook asks for attention: enabled, in a counted source, and not trusted. The same rule
 * the daemon logs an attention item by (`HookTrustAttention`).
 */
export const waitsForTrust = (hook: Pick<HookView, "trust" | "enabled" | "counted">): boolean =>
  hook.enabled && hook.counted && hook.trust.state !== "trusted";

/** A daemon hook a configuration change adds, or whose definition it changes. */
export interface HookChange {
  hookRef: string;
  hookId: string;
  change: "new" | "changed";
}

/** What a configuration change does to hooks (`hookChanges`). */
export interface HookChanges {
  hooks: readonly HookChange[];
  /** It changes which workflows load or which scopes count, so workflow and node hooks may start to. */
  scopes: boolean;
}

/**
 * The hooks a configuration change adds or changes, from the two parsed documents, or undefined when
 * it touches none. Only ids and the kind of change leave here: a definition holds program paths,
 * arguments and environment values. A definition left disabled needs no trust and is not listed;
 * enabling it changes it.
 *
 * This is what to show, never what is trusted: the daemon decides that from its own digests, so a
 * difference that is only spelling reads "changed" here and "trusted" on the hook's row.
 */
export function hookChanges(before: unknown, after: unknown): HookChanges | undefined {
  const was = new Map(declaredHooks(before).map((hook) => [hook.id, hook]));
  const hooks = declaredHooks(after).flatMap((hook): HookChange[] => {
    if (hook.enabled === false) return [];
    const old = was.get(hook.id);
    if (old !== undefined && sameValue(old, hook)) return [];
    return [{ hookRef: `daemon/${hook.id}`, hookId: hook.id, change: old === undefined ? "new" : "changed" }];
  });
  const scopes =
    !sameValue(field(before, "workflows"), field(after, "workflows")) ||
    !sameValue(field(field(before, "hooks"), "sources"), field(field(after, "hooks"), "sources"));
  return hooks.length > 0 || scopes ? { hooks, scopes } : undefined;
}

const field = (value: unknown, key: string): unknown => (isObject(value) ? value[key] : undefined);

/** `hooks.list` as written, each entry that has an id. */
function declaredHooks(config: unknown): (Record<string, unknown> & { id: string })[] {
  const list = field(field(config, "hooks"), "list");
  return Array.isArray(list)
    ? list.filter(
        (hook): hook is Record<string, unknown> & { id: string } => isObject(hook) && typeof hook["id"] === "string",
      )
    : [];
}

/** A delivery's state as a run status, for `StatusChip`. Skipped is not a run status: it has its own word. */
export function deliveryStatus(state: HookLastOutcome["state"]): RunStatus | undefined {
  switch (state) {
    case "pending":
      return "waiting";
    case "running":
      return "running";
    case "succeeded":
      return "succeeded";
    case "failed":
      return "failed";
    case "skipped":
      return undefined;
  }
}

/** The last delivery's line: the event, the attempts and the fixed code. Never what the hook wrote. */
export function outcomeLine(outcome: HookLastOutcome): string {
  const attempts = counted(outcome.attempts, "attempt");
  return `Last on ${outcome.event}, ${outcome.state}, ${attempts}${outcome.reasonCode ? `, ${outcome.reasonCode}` : ""}`;
}

/** At most five attempts a delivery gets (docs/hooks.md); a retry needs one left. */
export const DELIVERY_ATTEMPTS = 5;

/** Whether the last delivery can be retried: it failed and has an attempt left. */
export const retryable = (outcome: HookLastOutcome | undefined): boolean =>
  outcome !== undefined && outcome.state === "failed" && outcome.attempts < DELIVERY_ATTEMPTS;

/** The review's lines, as label and machine value, in the order a person checks them. */
export function reviewLines(review: HookTrustReviewView): { label: string; value: string }[] {
  return [
    { label: "Definition digest", value: review.definitionDigest },
    ...(review.programPath ? [{ label: "Program", value: review.programPath }] : []),
    ...(review.programDigest ? [{ label: "Program digest", value: review.programDigest }] : []),
    ...(review.interpreterPath ? [{ label: "Interpreter", value: review.interpreterPath }] : []),
  ];
}

/** What `hooks.trust` takes back: exactly what was reviewed, nothing re-read. */
export function reviewedParams(review: HookTrustReviewView): {
  hookRef: string;
  reviewed: { definitionDigest: string; programDigest?: string; interpreterPath?: string };
} {
  return {
    hookRef: review.hookRef,
    reviewed: {
      definitionDigest: review.definitionDigest,
      ...(review.programDigest ? { programDigest: review.programDigest } : {}),
      ...(review.interpreterPath ? { interpreterPath: review.interpreterPath } : {}),
    },
  };
}

const STALE_WORDS: Readonly<Record<string, string>> = {
  ref: "its reference",
  definitionDigest: "its definition",
  programDigest: "its program",
  interpreterPath: "its interpreter",
};

/**
 * A refusal, in Orrery's words from the code and the fixed fields of `details`. The daemon's own
 * message is not shown: a hook error's details can carry text a hook wrote, and a sentence built
 * from codes cannot.
 */
export function refusalText(error: Pick<ProtocolError, "code" | "details">): string {
  const details = error.details ?? {};
  switch (error.code) {
    case "REVISION_STALE": {
      const stale = Array.isArray(details["stale"])
        ? (details["stale"] as unknown[]).flatMap((key) =>
            typeof key === "string" && STALE_WORDS[key] ? [STALE_WORDS[key]] : [],
          )
        : [];
      return stale.length
        ? `Not trusted: ${stale.join(", ")} changed since you reviewed it. Review it again.`
        : "Not done: it changed since you looked. Review it again.";
    }
    case "HOOK_REFUSED": {
      const reason = details["reason"];
      const known = (HOOK_REFUSAL_REASONS as readonly unknown[]).includes(reason);
      return `Refused by the daemon${known ? ` (${reason as string})` : ""}.`;
    }
    case "CONNECTION_STALE":
      return "Not done: the connection changed since this was shown. Reload and try again.";
    case "HOOK_UNTRUSTED":
      return "Refused: the hook is not trusted.";
    case "AUTH_FORBIDDEN":
      return "Refused: this needs the hooks.trust permission, which only the owner holds.";
    case "PROTOCOL_METHOD":
      return "This daemon does not offer that any more. Its hooks flag may be off.";
    default:
      return `Not done (${/^[A-Z_]+$/.test(error.code) ? error.code : "an error"}).`;
  }
}
