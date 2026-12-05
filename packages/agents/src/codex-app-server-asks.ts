/**
 * Codex app-server asks as calls Orrery's policy decides (#1159), and the one-time answers that
 * go back. Each ask is mapped into the neutral call shape the ACP and Claude Agent SDK routes
 * map into (`PolicyCall`, #1119, #1155), so one policy decides all three routes and no rule
 * changes with the route: each call is the one the ACP route would decide for the same effect,
 * and what Codex says beyond it (the command's directory and parsed actions, its reason, the
 * network access, the MCP tool) is kept in the call's `context`, shown and never decided by.
 * Each effect also carries the ACP-shaped ask a person is shown, built from that very call.
 *
 * Only one-time answers leave Orrery: `accept`, `decline` or `cancel`, and for a permissions ask
 * nothing (`permissions: {}`, `scope: "turn"`). Never `acceptForSession`, an
 * exec-policy or network-policy amendment, a session-scoped grant or `strictAutoReview`: Codex
 * would remember those, and later calls would skip Orrery's policy (a rule removed, expired or
 * narrowed would never be consulted again). Orrery's own "always" answers go to its sidecar.
 */
import { isDeepStrictEqual } from "node:util";
import type * as acp from "@agentclientprotocol/sdk";
import type { McpToolClaim } from "@orrery/core";
import type { CommandAction } from "./codex-protocol/0.171.0/v2/CommandAction.js";
import type { FileUpdateChange } from "./codex-protocol/0.171.0/v2/FileUpdateChange.js";
import type { PolicyCall, PolicyCallContext, PolicyCommandAction } from "./policy-call.js";

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const optionalString = (v: unknown) => v === undefined || v === null || typeof v === "string";
const str = (v: unknown) => (typeof v === "string" && v ? v : undefined);

/** The asks Orrery answers through its policy. */
export const CODEX_POLICY_ASKS = [
  "item/commandExecution/requestApproval",
  "item/fileChange/requestApproval",
  "item/permissions/requestApproval",
  // An MCP tool call Codex asks about (#1163); any other elicitation is declined.
  "mcpServer/elicitation/request",
] as const;
export type CodexPolicyAsk = (typeof CODEX_POLICY_ASKS)[number];
export const isCodexPolicyAsk = (method: string): method is CodexPolicyAsk =>
  (CODEX_POLICY_ASKS as readonly string[]).includes(method);

/** Orrery's answer to one ask, before it is put in the ask's own response shape. */
export type CodexAskOutcome = "accept" | "decline" | "cancel";

/** The one-time choices an ask offers: Orrery's policy picks between them, and so does a person. */
export const CODEX_ASK_OPTIONS: acp.PermissionOption[] = [
  { optionId: "accept", name: "Allow once", kind: "allow_once" },
  { optionId: "decline", name: "Decline", kind: "reject_once" },
];

/** What the ask is about, for matching it to the live turn. */
export interface CodexAskTarget {
  threadId: string;
  turnId: string;
  itemId: string;
}

/**
 * An ask as Orrery's policy sees it, or why Orrery declines it without asking anybody. `effects` are
 * the calls it would make, each decided on its own by the policy: one refused declines the whole
 * ask, which Codex carries out as one. `review` is what a person is shown when the policy asks
 * them: every effect, so the answer covers all of them.
 *
 * A refused ask Orrery could read still says what it is in the neutral shape (`call`), for the
 * record: nothing decides it, and the refusal stands whatever the policy would say of it.
 */
export type CodexAskMapping =
  | {
      target: CodexAskTarget;
      effects: CodexAskEffect[];
      review: acp.RequestPermissionRequest;
      /**
       * The network access a command ask carries (`networkApprovalContext`, #1184): its host and protocol as
       * Codex's structured field names them, and the index of its own effect in `effects`.
       */
      network?: { host: string; protocol: string; effect: number };
    }
  | { target: CodexAskTarget | undefined; refused: string; call?: PolicyCall };

/**
 * One call an ask would make: `call`, the neutral call Orrery's policy decides (#1155), and
 * `request`, the same call as an ACP ask built from it, which a person is shown and whose
 * options an answer is picked from.
 */
export interface CodexAskEffect {
  call: PolicyCall;
  request: acp.RequestPermissionRequest;
}

/** An MCP tool call item Codex started and has not finished, as Orrery read it from `item/started`. */
export interface CodexMcpCall {
  itemId: string;
  turnId: string;
  server: string;
  tool: string;
  arguments: unknown;
  /** Set once an ask was bound to this call: one call gets one decision. */
  asked?: boolean;
}

/** What a mapping needs beyond the ask itself. */
export interface CodexAskContext {
  /** The changes of the file change item Codex started for the ask, in the same turn. */
  changes?: readonly FileUpdateChange[] | undefined;
  /** The MCP tool calls Codex started in the live turn and has not finished: what an MCP ask is about. */
  mcpCalls?: Iterable<CodexMcpCall> | undefined;
  /** The MCP servers Orrery configured for the session: an ask from any other is declined. */
  mcpServers?: ReadonlySet<string> | undefined;
  /**
   * The one Codex environment whose commands Orrery's checks decide: `local` (this machine)
   * unless given. On the exec gate route (#1171) it is the gate's, which runs on this machine's
   * filesystem through Orrery's executor, and `local` is attached to no thread.
   */
  environment?: string | undefined;
}

const text = (lines: (string | undefined)[]): acp.ToolCallContent[] => {
  const body = lines.filter((l): l is string => !!l).join("\n");
  return body ? [{ type: "content", content: { type: "text", text: body } }] : [];
};

/** Codex's parsed actions for a command, as a person reads them. */
function actionLine(a: CommandAction): string {
  switch (a.type) {
    case "read":
      return `read ${a.path}`;
    case "listFiles":
      return `list files${a.path ? ` in ${a.path}` : ""}`;
    case "search":
      return `search${a.query ? ` for ${a.query}` : ""}${a.path ? ` in ${a.path}` : ""}`;
    default:
      return `run ${a.command}`;
  }
}

const actionsProblem = (v: unknown) =>
  v === undefined ||
  v === null ||
  (Array.isArray(v) &&
    v.every(
      (a) =>
        isObject(a) &&
        typeof a.command === "string" &&
        (a.type === "unknown" ||
          (a.type === "read" && typeof a.path === "string" && typeof a.name === "string") ||
          ((a.type === "listFiles" || a.type === "search") && optionalString(a.path) && optionalString(a.query))),
    ))
    ? undefined
    : "parsed command actions Orrery does not know";

const targetOf = (p: Record<string, unknown>): CodexAskTarget | undefined =>
  typeof p.threadId === "string" && typeof p.turnId === "string" && typeof p.itemId === "string"
    ? { threadId: p.threadId, turnId: p.turnId, itemId: p.itemId }
    : undefined;

const request = (sessionId: string, toolCall: acp.ToolCallUpdate): acp.RequestPermissionRequest => ({
  sessionId,
  options: CODEX_ASK_OPTIONS,
  toolCall: { status: "pending", ...toolCall },
});

/** What an effect is to the policy: exactly the fields an ACP ask for it would carry. */
interface EffectShape {
  title: string;
  kind: acp.ToolKind;
  input?: unknown;
  /** Left out where the ACP ask names none (a command), empty where it names an empty list. */
  locations?: readonly string[];
  /** An MCP tool Codex names and Orrery cannot verify: decided as a claim (#1021). */
  mcpClaim?: McpToolClaim;
}

/** What only Codex says about an effect: kept with the call, never decided by. */
interface EffectAccount {
  reason?: string | undefined;
  context?: PolicyCallContext | undefined;
}

/**
 * One effect: the neutral call, with Codex's reason and context, and the ACP ask built from the
 * same title, kind, input and locations. So the ACP route, handed that ask, decides the very
 * call the policy decides here: `policyCallFromAcp(request)` is `call` less Codex's account.
 */
function effect(sessionId: string, toolCallId: string, shape: EffectShape, account: EffectAccount): CodexAskEffect {
  const locations = [...(shape.locations ?? [])];
  const context = account.context && Object.keys(account.context).length > 0 ? account.context : undefined;
  const call: PolicyCall = {
    title: shape.title,
    kind: shape.kind,
    ...(shape.input !== undefined ? { input: shape.input } : {}),
    locations,
    ...(account.reason ? { reason: account.reason } : {}),
    ...(context ? { context } : {}),
    ...(shape.mcpClaim ? { mcpClaim: shape.mcpClaim } : {}),
  };
  return {
    call,
    request: request(sessionId, {
      toolCallId,
      title: shape.title,
      kind: shape.kind,
      ...(shape.locations !== undefined ? { locations: locations.map((path) => ({ path })) } : {}),
      ...(shape.input !== undefined ? { rawInput: shape.input } : {}),
    }),
  };
}

/**
 * Codex's parsed actions in the neutral shape, as `actionsProblem` checked them. A read's `name`
 * is the last part of its path and is left out; an empty path or query is no path or query.
 */
const neutralActions = (actions: readonly CommandAction[]): PolicyCommandAction[] =>
  actions.map((a): PolicyCommandAction => {
    switch (a.type) {
      case "read":
        return { type: "read", command: a.command, path: a.path };
      case "listFiles":
        return { type: "listFiles", command: a.command, ...(a.path ? { path: a.path } : {}) };
      case "search":
        return {
          type: "search",
          command: a.command,
          ...(a.path ? { path: a.path } : {}),
          ...(a.query ? { query: a.query } : {}),
        };
      default:
        return { type: "unknown", command: a.command };
    }
  });

/** One ask's effects, and the review a person sees: the one effect, or all of them as one call. */
function mapped(
  sessionId: string,
  target: CodexAskTarget,
  effects: CodexAskEffect[],
  title: string,
  lines: (string | undefined)[],
): CodexAskMapping {
  if (effects.length === 1) {
    const only = effects[0]!.request;
    const content = text(lines);
    return {
      target,
      effects,
      review: content.length ? { ...only, toolCall: { ...only.toolCall, content } } : only,
    };
  }
  return {
    target,
    effects,
    review: request(sessionId, {
      toolCallId: target.itemId,
      title,
      kind: "other",
      locations: effects.flatMap((e) => e.call.locations.map((path) => ({ path }))),
      rawInput: { effects: effects.map((e) => ({ kind: e.call.kind, title: e.call.title })) },
      content: text([...lines, ...effects.map((e) => `- ${e.call.title}`)]),
    }),
  };
}

function commandAsk(
  sessionId: string,
  p: Record<string, unknown>,
  target: CodexAskTarget,
  environment: string = CODEX_LOCAL_ENVIRONMENT_ID,
): CodexAskMapping {
  const kind = p.kind ?? "command";
  if (kind !== "command" && kind !== "humanCommand" && kind !== "writeStdin")
    return { target, refused: "a command ask of a kind Orrery does not know" };
  // Input to a running terminal, which the ask does not show: no rule about the command decides it.
  if (kind === "writeStdin") {
    const call = stdinCall(p);
    return {
      target,
      refused: "a write to a running terminal, whose input the ask does not show",
      ...(call ? { call } : {}),
    };
  }
  for (const field of ["command", "cwd", "reason", "approvalId", "environmentId"])
    if (!optionalString(p[field])) return { target, refused: `a command ask whose ${field} is not a string` };
  // Orrery's checks read this machine's filesystem: a command in another of Codex's environments
  // is not one they can decide.
  if (p.environmentId !== environment)
    return {
      target,
      refused: "a command in a Codex environment other than this machine, which Orrery's checks do not read",
    };
  const actionsWrong = actionsProblem(p.commandActions);
  if (actionsWrong) return { target, refused: `a command ask with ${actionsWrong}` };
  const net = p.networkApprovalContext;
  if (
    net !== undefined &&
    net !== null &&
    !(isObject(net) && typeof net.host === "string" && net.host && typeof net.protocol === "string")
  )
    return { target, refused: "a command ask whose network context Orrery does not know" };
  const command = str(p.command);
  const cwd = str(p.cwd);
  const network = isObject(net) ? { host: net.host as string, protocol: net.protocol as string } : undefined;
  if (!command && !network) return { target, refused: "a command ask that names no command" };
  const actions = (p.commandActions as CommandAction[] | null | undefined) ?? [];
  const actionLines = actions.map(actionLine);
  const toolCallId = str(p.approvalId) ?? target.itemId;
  // Codex's own account of the ask, kept on each effect: its directory, how it reads the
  // command, and the network access it asks for alongside. None of it decides anything.
  const account: EffectAccount = {
    reason: str(p.reason),
    context: {
      ...(cwd ? { cwd } : {}),
      ...(actions.length ? { commandActions: neutralActions(actions) } : {}),
      ...(network ? { network } : {}),
    },
  };
  const effects: CodexAskEffect[] = [];
  if (command)
    effects.push(
      // The command is the call's input, so every command rule decides it whatever its title.
      effect(
        sessionId,
        toolCallId,
        { title: command, kind: "execute", input: { command, ...(cwd ? { cwd } : {}) } },
        account,
      ),
    );
  // The network access is an effect of its own: a rule about the command does not decide it.
  if (network)
    effects.push(
      effect(
        sessionId,
        command ? `${toolCallId}:network` : toolCallId,
        {
          title: `Network access to ${network.host} (${network.protocol})`,
          kind: "fetch",
          input: { url: `${network.protocol}://${network.host}` },
        },
        account,
      ),
    );
  const result = mapped(
    sessionId,
    target,
    effects,
    command ? `${command}, with network access to ${network?.host}` : "",
    [
      str(p.reason),
      cwd ? `in ${cwd}` : undefined,
      actionLines.length ? `Codex reads it as: ${actionLines.join("; ")}` : undefined,
    ],
  );
  return network && "effects" in result ? { ...result, network: { ...network, effect: effects.length - 1 } } : result;
}

/**
 * A write to a running terminal in the neutral shape, for the record of its refusal, when Orrery
 * can read the ask: the command it types into (its input is not shown), where, and why. It is
 * `approximate` and has no input, so were it ever decided no allow and no command rule could
 * pass it: the command named is the one running, not what is typed into it.
 */
function stdinCall(p: Record<string, unknown>): PolicyCall | undefined {
  for (const field of ["command", "cwd", "reason"]) if (!optionalString(p[field])) return undefined;
  const command = str(p.command);
  const cwd = str(p.cwd);
  const reason = str(p.reason);
  return {
    title: command ? `Input to ${command}` : "Input to a running command",
    kind: "execute",
    locations: [],
    approximate: true,
    ...(reason ? { reason } : {}),
    context: { stdin: true, ...(cwd ? { cwd } : {}) },
  };
}

/**
 * One change of a patch as the calls it makes, each with its own semantics: an edit or a
 * deletion; a move is the move itself (its rule, and the removal of both entries), the write of
 * its destination (edit rules and write protection) and the deletion of its source (delete
 * rules), as Codex's apply-patch writes the destination and then removes the original. Each
 * must hold.
 */
function changeEffects(
  sessionId: string,
  target: CodexAskTarget,
  c: FileUpdateChange,
  i: number,
  account: EffectAccount,
): CodexAskEffect[] {
  const id = `${target.itemId}:${i}`;
  if (c.kind.type === "delete")
    return [effect(sessionId, id, { title: `Delete ${c.path}`, kind: "delete", locations: [c.path] }, account)];
  if (c.kind.type === "update" && c.kind.move_path)
    return [
      effect(
        sessionId,
        id,
        { title: `Move ${c.path} to ${c.kind.move_path}`, kind: "move", locations: [c.path, c.kind.move_path] },
        account,
      ),
      effect(
        sessionId,
        `${id}:destination`,
        { title: `Write ${c.kind.move_path}`, kind: "edit", locations: [c.kind.move_path] },
        account,
      ),
      effect(sessionId, `${id}:source`, { title: `Delete ${c.path}`, kind: "delete", locations: [c.path] }, account),
    ];
  return [
    effect(
      sessionId,
      id,
      { title: `${c.kind.type === "add" ? "Add" : "Edit"} ${c.path}`, kind: "edit", locations: [c.path] },
      account,
    ),
  ];
}

const changeShape = (c: unknown) =>
  isObject(c) &&
  typeof c.path === "string" &&
  c.path !== "" &&
  isObject(c.kind) &&
  (c.kind.type === "add" || c.kind.type === "delete" || (c.kind.type === "update" && optionalString(c.kind.move_path)));

function fileChangeAsk(
  sessionId: string,
  p: Record<string, unknown>,
  target: CodexAskTarget,
  changes: readonly FileUpdateChange[] | undefined,
): CodexAskMapping {
  if (!optionalString(p.reason) || !optionalString(p.grantRoot))
    return { target, refused: "a file change ask whose reason or root is not a string" };
  // A write root for the rest of the session is a standing grant: Orrery answers each change.
  if (str(p.grantRoot)) return { target, refused: "a file change ask for a write root for the rest of the session" };
  // The ask itself names no file: the change it is about is the item Codex started for it.
  if (!changes || changes.length === 0) return { target, refused: "a file change ask for no change Orrery was shown" };
  if (!changes.every(changeShape)) return { target, refused: "a file change Orrery cannot show" };
  const account: EffectAccount = { reason: str(p.reason) };
  const effects = changes.flatMap((c, i) => changeEffects(sessionId, target, c, i, account));
  return mapped(sessionId, target, effects, `Change ${changes.length} files`, [str(p.reason)]);
}

/**
 * A permissions ask grants network access, or access to whole directories, for the rest of the
 * turn. Orrery's policy decides one call at a time: an allow for one call does not authorize every
 * call such a grant covers, and checking a few paths does not show every descendant is allowed.
 * So it is declined until Orrery has policy for grants with an extent (#1159 review); the calls
 * Codex then makes one by one are each asked about as usual.
 *
 * An ask Orrery can read is still kept in the neutral shape, for the record (`grantCall`).
 */
function permissionsAsk(p: Record<string, unknown>, target: CodexAskTarget): CodexAskMapping {
  const call = grantCall(p);
  return {
    target,
    refused: "a grant for the rest of the turn, which Orrery's one-call policy cannot decide",
    ...(call ? { call } : {}),
  };
}

const stringList = (v: unknown) =>
  v === undefined || v === null || (Array.isArray(v) && v.every((x) => typeof x === "string"));
const ACCESS_MODES = new Set(["read", "write", "deny"]);
const ENTRY_PATH_TYPES = new Set(["path", "glob_pattern", "special"]);

/** Whether a permissions ask's profile has the shape Codex 0.171.0 documents for it. */
function grantProfileShape(v: unknown): v is Record<string, unknown> {
  if (!isObject(v)) return false;
  const net = v.network;
  if (!(
    net === undefined ||
    net === null ||
    (isObject(net) && (net.enabled === null || typeof net.enabled === "boolean"))
  ))
    return false;
  const fs = v.fileSystem;
  if (fs === undefined || fs === null) return true;
  return (
    isObject(fs) &&
    stringList(fs.read) &&
    stringList(fs.write) &&
    (fs.entries === undefined ||
      (Array.isArray(fs.entries) &&
        fs.entries.every(
          (e) =>
            isObject(e) &&
            typeof e.access === "string" &&
            ACCESS_MODES.has(e.access) &&
            isObject(e.path) &&
            typeof e.path.type === "string" &&
            ENTRY_PATH_TYPES.has(e.path.type) &&
            (e.path.type !== "path" || typeof e.path.path === "string"),
        )))
  );
}

/**
 * A permissions ask in the neutral shape, when Orrery can read it: the profile as Codex sent it
 * (its input), the paths it names, and that it is a grant for the turn. It is `approximate`, so
 * were it ever decided no allow could pass it. Undefined for an ask whose shape is unknown.
 */
function grantCall(p: Record<string, unknown>): PolicyCall | undefined {
  if (typeof p.cwd !== "string" || !optionalString(p.reason) || !grantProfileShape(p.permissions)) return undefined;
  const fs = isObject(p.permissions.fileSystem) ? p.permissions.fileSystem : undefined;
  const named = [
    ...((fs?.read as string[] | null | undefined) ?? []),
    ...((fs?.write as string[] | null | undefined) ?? []),
    ...((fs?.entries as { path: { type: string; path?: string } }[] | undefined) ?? []).flatMap((e) =>
      e.path.type === "path" && e.path.path ? [e.path.path] : [],
    ),
  ];
  const reason = str(p.reason);
  return {
    title: "Access for the rest of the turn",
    kind: "other",
    input: { permissions: p.permissions },
    locations: [...new Set(named)],
    approximate: true,
    ...(reason ? { reason } : {}),
    context: { grant: { scope: "turn" }, ...(p.cwd ? { cwd: p.cwd } : {}) },
  };
}

/**
 * Codex's id for the environment on the machine it runs on: every command ask the pinned Codex
 * (0.171.0) sends for a local command names it. Anything else, absent and null included, is
 * not positive evidence of this machine, whose filesystem Orrery's protected-path and rule
 * checks read, so it is not decided as one.
 */
export const CODEX_LOCAL_ENVIRONMENT_ID = "local";
export const isCodexLocalEnvironment = (id: unknown): boolean => id === CODEX_LOCAL_ENVIRONMENT_ID;

/** What is wrong with a `thread/environment/connected` payload, or undefined when it names a thread and an environment. */
export function codexEnvironmentProblem(params: unknown): string | undefined {
  if (!isObject(params)) return "params that are not an object";
  if (typeof params.threadId !== "string" || !params.threadId) return "an environment connection without its thread";
  if (typeof params.environmentId !== "string") return "an environment connection without its id";
  return undefined;
}

/**
 * Whether a `thread/environment/connected` fences the connection: a connection of any thread
 * on it (subagent threads act under the same checks) to an environment other than `local`, or
 * a report Orrery cannot read.
 */
export const codexEnvironmentForeign = (params: unknown): boolean =>
  codexEnvironmentProblem(params) !== undefined ||
  !isCodexLocalEnvironment((params as { environmentId: unknown }).environmentId);

/**
 * Codex's ask as the calls Orrery's policy decides, or why Orrery declines it unasked. A file change
 * ask names no file: `ctx.changes` is the file change item Codex started for it.
 */
export function codexAskRequest(
  sessionId: string,
  method: CodexPolicyAsk,
  params: unknown,
  ctx: CodexAskContext = {},
): CodexAskMapping {
  if (!isObject(params)) return { target: undefined, refused: "an ask whose params are not an object" };
  if (method === "mcpServer/elicitation/request") return mcpAsk(sessionId, params, ctx);
  const target = targetOf(params);
  if (!target) return { target: undefined, refused: "an ask without its thread, turn and item" };
  switch (method) {
    case "item/commandExecution/requestApproval":
      return commandAsk(sessionId, params, target, ctx.environment);
    case "item/fileChange/requestApproval":
      return fileChangeAsk(sessionId, params, target, ctx.changes);
    case "item/permissions/requestApproval":
      return permissionsAsk(params, target);
  }
}

/** Codex's mark on an elicitation that asks to run an MCP tool call, not for a server's own form. */
export const CODEX_MCP_TOOL_CALL_ASK = "mcp_tool_call";

/**
 * An MCP tool call Codex asks about (#1163), decided as the ACP route decides one: Orrery's
 * policy for `<server>: <tool>`, of kind `other`. The elicitation names no item, so it is
 * matched to the call Codex started in the same turn for the same server, tool and arguments,
 * and those are what is decided: a server Orrery did not configure, an ask for no started call,
 * and anything else elicited (a server's own form or URL, a non-goal) are declined, as is an ask
 * that matches several running calls (identical ones in flight) or a call already asked about.
 * The session binds the decision to the matched call and accepts only while it still runs.
 */
function mcpAsk(sessionId: string, p: Record<string, unknown>, ctx: CodexAskContext): CodexAskMapping {
  if (typeof p.threadId !== "string" || typeof p.turnId !== "string" || typeof p.serverName !== "string")
    return { target: undefined, refused: "an MCP ask without its thread, turn and server" };
  const meta = p._meta;
  if (p.mode !== "form" || !isObject(meta) || meta.codex_approval_kind !== CODEX_MCP_TOOL_CALL_ASK)
    return { target: undefined, refused: "an MCP elicitation that is not a tool call ask" };
  if (!ctx.mcpServers?.has(p.serverName))
    return { target: undefined, refused: "an MCP ask from a server Orrery did not configure" };
  if (typeof meta.tool_name !== "string" || !meta.tool_name)
    return { target: undefined, refused: "an MCP ask without its tool" };
  const args = meta.tool_params ?? null;
  const matches = [...(ctx.mcpCalls ?? [])].filter(
    (c) =>
      c.turnId === p.turnId &&
      c.server === p.serverName &&
      c.tool === meta.tool_name &&
      isDeepStrictEqual(c.arguments ?? null, args),
  );
  if (matches.length === 0) return { target: undefined, refused: "an MCP ask for no call Codex started in this turn" };
  // Identical calls in flight: the ask names no item, so which one it is about is unknown.
  if (matches.length > 1) return { target: undefined, refused: "an MCP ask that matches more than one running call" };
  const call = matches[0]!;
  // One decision per call: a second ask for a call already asked about is not attributed to it.
  if (call.asked) return { target: undefined, refused: "a second MCP ask for one call" };
  const target = { threadId: p.threadId, turnId: call.turnId, itemId: call.itemId };
  const title = `${call.server}: ${call.tool}`;
  const description = str(meta.tool_description);
  // Titled `server: tool`, but decided as a claim (#1021, #1155 review): the server is one Orrery
  // configured (checked above), yet the tool's name, arguments and description are Codex's
  // account, which Orrery cannot bind to what the server will do. So no allow of any kind decides
  // it (a typed or default allow included), while a deny or ask written for `server: tool` still
  // applies, and the call is asked each time unless something denies it.
  const only = effect(
    sessionId,
    call.itemId,
    {
      title,
      kind: "other",
      input: call.arguments,
      locations: [],
      mcpClaim: {
        source: "codex-app-server-elicitation",
        verified: false,
        identity: { server: call.server, tool: call.tool },
      },
    },
    {
      context: {
        mcp: {
          server: call.server,
          tool: call.tool,
          ...(description ? { description } : {}),
          verified: false,
          serverConfigured: true,
        },
      },
    },
  );
  return mapped(sessionId, target, [only], title, [description]);
}

/**
 * The response to `method` for `outcome`: only ever a one-time decision. A permissions ask is
 * never granted (see `permissionsAsk`): it gets nothing, for this turn.
 */
export function codexAskResponse(method: CodexPolicyAsk, outcome: CodexAskOutcome): unknown {
  if (method === "item/permissions/requestApproval") return { permissions: {}, scope: "turn" };
  // No content and no `_meta`: nothing Codex would remember for the next call.
  if (method === "mcpServer/elicitation/request") return { action: outcome, content: null, _meta: null };
  return { decision: outcome };
}

/** An argv vector as one shell-readable line: each word quoted only when it needs it. */
export function codexCommandLine(argv: readonly string[]): string {
  return argv.map((w) => (/^[A-Za-z0-9_@%+=:,./-]+$/.test(w) ? w : `'${w.replace(/'/g, `'\\''`)}'`)).join(" ");
}

/**
 * The permission Orrery decides before a sandboxed command step runs (#1180): an execute call
 * titled with the command line, as an agent's own command would be, offering one-time choices only.
 */
export function codexCommandStepRequest(
  sessionId: string,
  toolCallId: string,
  argv: readonly string[],
  cwd: string,
): acp.RequestPermissionRequest {
  return request(sessionId, {
    toolCallId,
    title: codexCommandLine(argv),
    kind: "execute",
    rawInput: { command: [...argv], cwd },
  });
}
