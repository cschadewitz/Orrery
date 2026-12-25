/**
 * How Orrery's policy decides a call to one of its peer tools on a route that answers them in its
 * own process (#376; the Claude Agent SDK's `orrery` server, Codex app-server's `orrery` dynamic
 * tools), the same way the ACP relay decides `orrery-peers` (acp-session.ts, `memoryToolDecision`):
 *
 * - The call is decided as `orrery-peers: <tool>` of kind `other`, so one rule covers every route.
 * - The node's collaboration grant (under the owner's opt-in) stands in for the policy's default
 *   decision only. A rule that matches still decides: deny (or a protected location) refuses, ask
 *   puts this one call to a person as a one-time allow, and the policy is read again after the
 *   answer. Nothing a person answers here is remembered.
 * - Only in the live turn; each decision is recorded through `note`.
 *
 * Orrery's project memory tools (#1815, `memory-tools-in-process.ts`) are decided the same way, as
 * `orrery-memory: <tool>` (`server`), with the owner's opt-in in the grant's place.
 */
import type * as acp from "@agentclientprotocol/sdk";
import { randomUUID } from "node:crypto";
import type { PermissionPolicy } from "@orrery/core";
import type { PermissionInvocation } from "./acp-session.js";
import { ORRERY_PEERS_SERVER } from "./peer-tools.js";
import {
  explainPermission,
  permissionRuleRecord,
  resolvePermission,
  type PermissionEvalContext,
  type PermissionRuleRecord,
} from "./permissions.js";

/** Why a peer tool call was refused before it ran; each route says it in its own words. */
export type PeerToolPolicyRefusal =
  "no-turn" | "failed" | "denied" | "protected" | "declined" | "no-answerer" | "unanswered" | "changed";

/** What the agent is told for each refusal: fixed texts, the same on every in-process route. */
export const PEER_TOOL_POLICY_REFUSALS: Readonly<Record<PeerToolPolicyRefusal, string>> = {
  "no-turn": "Orrery answers its peer tools only during a live turn; nothing was done.",
  failed: "Orrery could not decide this peer tool call; nothing was done.",
  denied: "Orrery's permission policy denies this peer tool call; nothing was done.",
  protected: "Orrery's permission policy denies this peer tool call; nothing was done.",
  declined: "The person declined this peer tool call; nothing was done.",
  "no-answerer":
    "Orrery's permission policy asks a person about this peer tool call, and nobody can answer in this run; nothing was done.",
  unanswered: "Nobody answered Orrery's ask about this peer tool call; nothing was done.",
  changed: "Orrery's permission policy denies this peer tool call now; nothing was done.",
};

export interface PeerToolPolicyOptions {
  /** Orrery's own server the tool is decided under; omitted, `orrery-peers`. */
  server?: string | undefined;
  /** What the agent passed, for a person who is asked; omitted, the ask does not show it. */
  rawInput?: unknown;
  /** The peer tool's name (`peer_send`, …). */
  tool: string;
  /** The route's id for the call, for the ask and the record. */
  toolCallId?: string | undefined;
  sessionId: string;
  /** The policy as it is now, read again for every decision. */
  policy: () => Promise<PermissionPolicy>;
  scope: PermissionEvalContext;
  /** The live turn the call belongs to. */
  turn: { readonly id: string; readonly signal: AbortSignal };
  /** Whether that turn is still the session's live one. */
  live: () => boolean;
  /** Who answers an ask; omitted, nobody, and a rule that asks refuses. */
  ask?:
    | ((request: acp.RequestPermissionRequest, invocation: PermissionInvocation) => Promise<string | undefined>)
    | undefined;
  /** A host that cannot hold or record an ask fails the turn. */
  onAskFailed?: ((turnId: string, error: unknown) => void) | undefined;
  /** Each decision, for the step's record: `orrery`, `orrery:denied`, `orrery:ask:allow_once`, … */
  note: (decision: string, rule?: PermissionRuleRecord) => void;
}

/**
 * A call's signal on an in-process route: it ends with `signal` (the turn, the request) or at the
 * server's own deadline (`timeoutMs`, above the longest `inbox_wait`), as the relay bounds it.
 */
export function boundedPeerSignal(
  signal: AbortSignal,
  server: { readonly timeoutMs?: number | undefined },
): AbortSignal {
  return server.timeoutMs !== undefined ? AbortSignal.any([signal, AbortSignal.timeout(server.timeoutMs)]) : signal;
}

/** The title a call to one of Orrery's own servers' tools is decided under, on every route. */
export function peerToolPolicyTitle(tool: string, server: string = ORRERY_PEERS_SERVER): string {
  return `${server}: ${tool}`;
}

/** Decide one peer (or memory) tool call: allowed, or the reason it was refused. */
export async function decidePeerToolCall(
  o: PeerToolPolicyOptions,
): Promise<{ allowed: true } | { allowed: false; refusal: PeerToolPolicyRefusal }> {
  const server = o.server ?? ORRERY_PEERS_SERVER;
  const title = peerToolPolicyTitle(o.tool, server);
  const refuse = (decision: string, refusal: PeerToolPolicyRefusal, rule?: PermissionRuleRecord) => {
    o.note(`orrery:${decision}`, rule);
    return { allowed: false as const, refusal };
  };
  const request = (options: acp.PermissionOption[]): acp.RequestPermissionRequest => ({
    sessionId: o.sessionId,
    toolCall: {
      toolCallId: o.toolCallId ?? `${server}-${randomUUID()}`,
      title,
      kind: "other",
      locations: [],
      ...(o.rawInput !== undefined ? { rawInput: o.rawInput } : {}),
    },
    options,
  });
  const explain = (policy: PermissionPolicy) => explainPermission(policy, request([]), o.scope);
  if (!o.live()) return refuse("no-turn", "no-turn");
  let loaded: PermissionPolicy;
  try {
    loaded = await o.policy();
  } catch {
    return refuse("failed", "failed");
  }
  if (!o.live()) return refuse("turn-ended", "no-turn");
  const explained = explain(loaded);
  const rule = permissionRuleRecord(explained);
  // The grant stands in for the default only; a matching rule's allow is an allow too.
  if (explained.basis === "default" || explained.decision === "allow") {
    o.note("orrery", rule);
    return { allowed: true };
  }
  if (explained.decision !== "ask")
    return explained.basis === "protected"
      ? refuse("deny:protected", "protected", rule)
      : refuse("denied", "denied", rule);
  const invocation: PermissionInvocation = {
    sessionId: o.sessionId,
    turnId: o.turn.id,
    invocationId: randomUUID(),
    signal: o.turn.signal,
  };
  let asked: Awaited<ReturnType<typeof resolvePermission>>;
  try {
    asked = await resolvePermission(loaded, {
      // One-time options only: nothing a person answers here is remembered.
      request: request([
        { optionId: "allow", name: "Allow once", kind: "allow_once" },
        { optionId: "reject", name: "Reject", kind: "reject_once" },
      ]),
      signal: o.turn.signal,
      scope: o.scope,
      ...(o.ask
        ? {
            ask: async (req: acp.RequestPermissionRequest) => {
              try {
                return await o.ask!(req, invocation);
              } catch (error) {
                if (o.live()) o.onAskFailed?.(o.turn.id, error);
                throw error;
              }
            },
          }
        : {}),
    });
  } catch {
    return refuse("ask:failed", "failed", rule);
  }
  if (!o.live()) return refuse(`${asked.decision}:turn-ended`, "no-turn", rule);
  if (asked.decision !== "ask:allow_once")
    return refuse(
      asked.decision,
      asked.decision === "ask:no-answerer"
        ? "no-answerer"
        : asked.decision.startsWith("ask:reject")
          ? "declined"
          : asked.decision.startsWith("deny")
            ? "denied"
            : "unanswered",
      asked.rule ?? rule,
    );
  // The wait may have been long: the policy again, and the turn must still be live.
  let after: PermissionPolicy;
  try {
    after = await o.policy();
  } catch {
    return refuse("ask:allow_once:failed", "failed", rule);
  }
  const now = explain(after);
  if (now.decision === "deny") return refuse("ask:allow_once:denied-since", "changed", permissionRuleRecord(now));
  if (!o.live()) return refuse("ask:allow_once:turn-ended", "no-turn", rule);
  o.note("orrery:ask:allow_once", rule);
  return { allowed: true };
}
