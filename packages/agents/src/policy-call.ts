/**
 * One tool call as Orrery's policy sees it (#1119), whichever route it arrived by.
 *
 * The policy (`explainPermission`), the judged lane, the protected-path check and the
 * "always" recorder used to read ACP's `session/request_permission` shape directly. A second
 * route, the Claude Agent SDK's `canUseTool` and hook inputs, would otherwise need its own
 * copy of that security-critical code. So both routes map their calls into `PolicyCall`, and
 * only this shape is decided. The Codex app-server's asks map into it as well (#1155,
 * `codex-app-server-asks.ts`), with what Codex says beyond them kept in `context`.
 *
 * The mapping from ACP keeps what the policy read before exactly: the agent's title (empty
 * when it sent none), its kind (`other` when it sent none), its raw input, its locations in
 * order, and the MCP tool its metadata claims. The rest (`toolName`, `caller`, `reason`) is
 * context a route may know. The policy does not decide by it.
 */
import type * as acp from "@agentclientprotocol/sdk";
import { mcpToolClaimOf, type McpToolClaim } from "@orrery/core";

export interface PolicyCall {
  /** The agent's own display title: matched by title rules, never trusted as a fact. */
  readonly title: string;
  /** The tool kind the agent reported (an ACP `ToolKind`), or `other`: advice, not a checked fact. */
  readonly kind: string;
  /** The tool's own input as the agent sent it, when it did: a command is read from `input.command`. */
  readonly input?: unknown;
  /** The paths the call says it touches, as written: relative ones read against the call's cwd. */
  readonly locations: readonly string[];
  /** An MCP tool the call's metadata claims to run and Orrery cannot verify (#1021). */
  readonly mcpClaim?: McpToolClaim | undefined;
  /**
   * Other forms of the title the same call takes on another route (the hook's own, #1119
   * review): a deny or an ask title rule that matches any of them holds. No allow is matched
   * by one.
   */
  readonly titleForms?: readonly string[] | undefined;
  /**
   * Orrery cannot reproduce how an ACP ask would describe this call (its title, or the locations
   * it would name), so a rule written against that ask may or may not hold for it (#1119
   * review). It is decided at least as strictly as the ask would be: no allow rule decides it,
   * a deny or ask title rule whose other conditions hold decides it, and a fallthrough `allow`
   * asks instead (`unverified-identity`).
   */
  readonly approximate?: true | undefined;
  /** The agent's own name for the tool (`Bash`, `mcp__github__create_issue`), when the route has one. */
  readonly toolName?: string | undefined;
  /** Who made the call: the root agent, or a subagent started by the parent tool call named. */
  readonly caller?: { readonly parentToolCallId: string } | undefined;
  /** Why the agent says it asks, when it says: shown to people, never decided by. */
  readonly reason?: string | undefined;
  /**
   * What the route was told about the call beyond what the policy reads (#1155): the directory
   * a command runs in, how the agent itself reads the command, the network access or the MCP
   * tool it names, a grant it asks for. Shown to people and kept with the call, never decided
   * by: every field is the agent's own account, which Orrery has not checked unless the field
   * says so.
   */
  readonly context?: PolicyCallContext | undefined;
}

/** A route's account of a call beyond what the policy reads (`PolicyCall.context`, #1155). */
export interface PolicyCallContext {
  /** The directory the agent says the call runs in. */
  readonly cwd?: string | undefined;
  /**
   * The agent's own reading of a command, one entry per action it sees in it (Codex's parsed
   * `commandActions`). Best-effort display: a command rule matches the command's own words,
   * never this.
   */
  readonly commandActions?: readonly PolicyCommandAction[] | undefined;
  /** Network access the call asks for, as the agent names it. */
  readonly network?: { readonly host: string; readonly protocol: string } | undefined;
  /**
   * The MCP tool the call is for, as the route names it. `verified: false`: the tool's name is
   * the agent's claim, as are any title and description; only `serverConfigured` is Orrery's own
   * check, that the server is one Orrery configured for the session (#1021, #1163).
   */
  readonly mcp?:
    | {
        readonly server: string;
        readonly tool: string;
        readonly description?: string | undefined;
        readonly verified: false;
        readonly serverConfigured: boolean;
      }
    | undefined;
  /** The call types into a command that is already running; what it types is not shown. */
  readonly stdin?: true | undefined;
  /** A standing grant the agent asks for (for the rest of the turn), not one call. */
  readonly grant?: { readonly scope: "turn" } | undefined;
}

/** One action the agent reads in a command (`PolicyCallContext.commandActions`). */
export interface PolicyCommandAction {
  readonly type: "read" | "listFiles" | "search" | "unknown";
  /** The part of the command the action is. */
  readonly command: string;
  readonly path?: string | undefined;
  readonly query?: string | undefined;
}

/** `request` as the policy reads it: the call ACP describes. */
export function policyCallFromAcp(request: acp.RequestPermissionRequest): PolicyCall {
  return policyCallFromAcpToolCall(request.toolCall);
}

/** One ACP tool call (an ask's, or one built in ACP shape) as the policy reads it. */
export function policyCallFromAcpToolCall(tc: acp.ToolCallUpdate): PolicyCall {
  const mcpClaim = mcpToolClaimOf(tc);
  return {
    title: tc.title ?? "",
    kind: tc.kind ?? "other",
    ...(tc.rawInput !== undefined ? { input: tc.rawInput } : {}),
    locations: (tc.locations ?? []).map((l) => l.path),
    ...(mcpClaim !== undefined ? { mcpClaim } : {}),
  };
}

/**
 * The call a policy function was given: a `PolicyCall` as it is, an ACP request mapped. The
 * policy's exported functions take either, so the ACP route and its tests keep calling them
 * as before while another route passes its own mapping.
 */
export type PolicyCallInput = PolicyCall | acp.RequestPermissionRequest;

export function asPolicyCall(call: PolicyCallInput): PolicyCall {
  return isAcpRequest(call) ? policyCallFromAcp(call) : call;
}

function isAcpRequest(call: PolicyCallInput): call is acp.RequestPermissionRequest {
  return (
    typeof (call as { toolCall?: unknown }).toolCall === "object" && (call as { toolCall?: unknown }).toolCall !== null
  );
}

/** The text a command rule reads: the shape `commandTextOf` takes, from a `PolicyCall`. */
export function commandSource(call: PolicyCall): { title: string; rawInput?: unknown } {
  return call.input !== undefined ? { title: call.title, rawInput: call.input } : { title: call.title };
}
