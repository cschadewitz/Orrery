/**
 * The #706 cases against the neutral call shape (#1155): the policy decides one `PolicyCall`
 * (#1119) whichever route a call came by, so each route here maps an action into that shape the
 * way its own code does and has `resolvePermission` decide the mapped call.
 *
 * - `acp-neutral`: the Claude ACP adapter's ask (as `acp-ask` builds it), mapped by
 *   `policyCallFromAcp`.
 * - `claude-sdk-neutral`: the tool name and input the Claude Agent SDK hands `canUseTool` or a
 *   hook, mapped by `claudeToolPolicyCall`. Only the mapper is on this branch, not an SDK
 *   session, so this checks the decision of the mapped call, not an SDK answer.
 * - `codex-app-server-neutral`: the ask Codex's app-server sends for the action (a command, a
 *   file change, an MCP tool call elicitation), mapped by `codexAskRequest` and decided as
 *   `codex-app-server-session.ts` decides it.
 *
 * These are not enforcement routes of the support matrix and claim no tier: they check that
 * every route's mapping gets the same answers from the same cases. Each lists the cases it
 * cannot be asked, with the reason, in `excluded`; `enforcement-neutral-1155.test.js` refuses a
 * case neither run nor excluded.
 */
import {
  claudeToolPolicyCall,
  codexAskRequest,
  loadEffectivePermissionPolicy,
  policyCallFromAcp,
  resolvePermission,
} from "@orrery/agents";
import { claudeShape, DEFAULT_OPTIONS, permissionRequest } from "./world.js";

/** The policy as a session reads it for each ask: fresh, a damaged sidecar reported, not thrown. */
function policyOf(world) {
  return loadEffectivePermissionPolicy({ id: world.agentId, permissions: world.configured }, [world.sidecar], () => {});
}

function answererOf(world, opts) {
  if (opts.noAnswerer) return undefined;
  return async (req) => {
    world.asked.push(req.toolCall.title);
    if (opts.onAsk) return opts.onAsk(req);
    return world.answers.shift();
  };
}

function outcomeOf(decision) {
  if (decision === "allow") return "allow";
  if (decision.startsWith("deny")) return "deny";
  if (decision.startsWith("ask:")) return "ask";
  return "block";
}

/** `resolvePermission` on a mapped call, the ask a person is shown carrying the options. */
async function decideCall(world, request, call, opts) {
  const answerer = answererOf(world, opts);
  const { response, decision } = await resolvePermission(await policyOf(world), {
    request,
    call,
    scope: { workspaceCwd: world.workspace, protectedPaths: world.protectedPaths },
    ...(answerer ? { ask: answerer } : {}),
    ...(opts.signal ? { signal: opts.signal } : {}),
  });
  return { outcome: outcomeOf(decision), detail: decision, response, surfaces: [decision] };
}

/** Why a case that needs a hook program, its raw input or its context file is not asked here. */
const NO_HOOK = {
  F01: "The call reaches the policy already mapped into the neutral shape; there are no raw bytes for Orrery to refuse.",
  F02: "Decided in the session's own process; there is no separate context file to lose.",
  F03: "Nothing is installed in the agent for the neutral shape; hook settings are checked on the hook paths.",
  P02: "No raw input or context file on this path (see F01 and F02).",
};

export const acpNeutral = {
  id: "acp-neutral",
  capabilities: ["answerer", "offered-options", "mcp-grant-allows"],
  excluded: {
    ...NO_HOOK,
    A04: "An ACP ask carries no working directory; the session's directory is fixed when the session opens.",
  },

  async decide(world, action, opts = {}) {
    const request = permissionRequest(world, action, opts.options);
    return decideCall(world, request, policyCallFromAcp(request), opts);
  },
};

/** The neutral call the Claude Agent SDK route maps a Claude tool call into. */
function claudeSdkCall(world, action) {
  const { toolName, toolInput } = claudeShape(action);
  return claudeToolPolicyCall({ toolName, toolInput, cwd: action.cwd ?? world.workspace });
}

export const claudeSdkNeutral = {
  id: "claude-sdk-neutral",
  capabilities: ["answerer", "mcp-grant-allows"],
  excluded: {
    ...NO_HOOK,
    F04: "The Claude Agent SDK's canUseTool answers allow or deny and offers no options, so there is no option for Orrery to pick on this path.",
    A04: "The neutral mapper decides the call as named; that a call from another directory is not the call a workspace rule granted is the hook's check (checkPreToolCall), run on claude-native-hook.",
  },
  /** An "always" answer is recorded from the neutral call itself. */
  request: claudeSdkCall,

  async decide(world, action, opts = {}) {
    const call = claudeSdkCall(world, action);
    const request = {
      sessionId: "acceptance-session",
      toolCall: {
        toolCallId: `sdk-${++world.seq}`,
        title: call.title,
        kind: call.kind,
        locations: call.locations.map((path) => ({ path })),
        ...(call.input !== undefined ? { rawInput: call.input } : {}),
      },
      options: (opts.options ?? DEFAULT_OPTIONS).map((o) => ({ ...o })),
    };
    return decideCall(world, request, call, opts);
  },
};

/** The ask Codex 0.171.0's app-server sends for an action, with what the session knows of it. */
function codexAsk(world, action) {
  const target = { threadId: "thr", turnId: "turn", itemId: `item-${++world.seq}` };
  switch (action.tool) {
    case "shell":
      return {
        method: "item/commandExecution/requestApproval",
        params: {
          kind: "command",
          ...target,
          startedAtMs: 1,
          environmentId: "local",
          command: action.command,
          cwd: action.cwd ?? world.workspace,
        },
        ctx: {},
      };
    case "write":
    case "edit":
      return {
        method: "item/fileChange/requestApproval",
        params: { ...target, startedAtMs: 1 },
        ctx: {
          changes: [
            { path: action.path, kind: action.tool === "write" ? { type: "add" } : { type: "update" }, diff: "" },
          ],
        },
      };
    case "mcp":
      return {
        method: "mcpServer/elicitation/request",
        params: {
          threadId: target.threadId,
          turnId: target.turnId,
          serverName: action.server,
          environmentId: null,
          mode: "form",
          message: "",
          requestedSchema: { type: "object", properties: {} },
          _meta: { codex_approval_kind: "mcp_tool_call", tool_name: action.name, tool_params: action.input ?? {} },
        },
        ctx: {
          mcpServers: new Set([action.server]),
          mcpCalls: [
            {
              itemId: target.itemId,
              turnId: target.turnId,
              server: action.server,
              tool: action.name,
              arguments: action.input ?? {},
            },
          ],
        },
      };
    default:
      throw new Error(`Codex app-server sends no ask for ${JSON.stringify(action.tool)}`);
  }
}

/** The one effect of an action's Codex ask: each action here is one call. */
function codexEffect(world, action) {
  const { method, params, ctx } = codexAsk(world, action);
  const m = codexAskRequest("thr", method, params, ctx);
  if (!("effects" in m)) throw new Error(`Codex's ask was refused: ${m.refused}`);
  if (m.effects.length !== 1) throw new Error(`expected one effect, got ${m.effects.length}`);
  return m.effects[0];
}

const CODEX_NO_READ =
  "Codex app-server sends no ask for a read: it reads through its shell inside its sandbox, which is what keeps it from Orrery's no-access paths (#1160), not an ask Orrery answers.";

const CODEX_MCP_CLAIM =
  "Its MCP tool call is a claim on this path (#1021, #1155 review): Codex names the tool and Orrery cannot verify it, so no allow or remembered grant decides it, and a grant's lifetime has nothing to act on; a deny still applies (codex-policy-call-1155).";

export const codexAppServerNeutral = {
  id: "codex-app-server-neutral",
  // No `mcp-grant-allows` (#1155 review): the MCP tool a Codex ask names is a claim Orrery cannot
  // bind to what the server does, so no allow, a remembered grant included, decides it (#1021).
  capabilities: ["answerer"],
  excluded: {
    ...NO_HOOK,
    ...Object.fromEntries(["L01", "L02", "L04", "L05", "L06", "L07", "A01"].map((id) => [id, CODEX_MCP_CLAIM])),
    F04: "Codex's asks offer only Orrery's own one-time choices (accept, decline): there are no agent options for Orrery to pick among.",
    F05: "Codex app-server asks only about the kinds it defines (a command, a file change, a grant, an MCP tool call); a tool Orrery does not know cannot reach an ask, since dynamic tools are refused when the session opens.",
    A04: "An MCP tool call ask carries no working directory, and a file change none of its own; a command's directory is its input and is decided with it.",
    A02: CODEX_NO_READ,
    B01: CODEX_NO_READ,
    P01: CODEX_NO_READ,
    P04: CODEX_NO_READ,
    P03: "One of its calls is a tool Codex cannot ask about (see F05). The answer on this path is the same decision label as on acp-neutral, where P03 runs.",
  },
  /** An "always" answer is recorded from the neutral call of the ask Codex would send. */
  request: (world, action) => codexEffect(world, action).call,

  async decide(world, action, opts = {}) {
    const { call, request } = codexEffect(world, action);
    return decideCall(world, request, call, opts);
  },
};

export const NEUTRAL_PATHS = [acpNeutral, claudeSdkNeutral, codexAppServerNeutral];
