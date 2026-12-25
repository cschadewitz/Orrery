// What a permission policy says of an ask, over drawn policies and calls, from packages/agents/src/permissions.ts.
import { explainPermission, judgedPolicyRule } from "../../../packages/agents/src/permissions.ts";
import { derivePermissionRules, isWildcardPermissionRule } from "../../../packages/core/src/model/agent.ts";
import { mcpToolClaimOf } from "../../../packages/core/src/model/command-words.ts";
import { commandLine, drawn, KINDS, PATHS, policy, rule, ruleMatch, toolCall, WORKSPACE } from "./rules.mjs";

const context = (d) => (d.often(0.85) ? { workspaceCwd: WORKSPACE } : {});

export default {
  /** An ask an agent sends over ACP. */
  asked: {
    run: ({ policy, call, ctx }) =>
      explainPermission(policy, { sessionId: "s", toolCall: { toolCallId: "t", ...call }, options: [] }, ctx),
    cases: drawn(2000, (d) => ({ policy: policy(d), call: toolCall(d), ctx: context(d) })),
  },
  /** A call of another route, which may have other titles or none that is exact. */
  call: {
    run: ({ policy, call, ctx }) => explainPermission(policy, call, ctx),
    cases: drawn(900, (d) => ({
      policy: policy(d),
      call: {
        title: d.pick(["Read src/a.ts", "Find `src`", "git push"]),
        kind: d.pick(["read", "search", "execute"]),
        locations: d.some(2, () => d.pick(PATHS)),
        ...(d.often(0.4) ? { input: { command: commandLine(d) } } : {}),
        ...(d.often(0.7)
          ? { titleForms: d.some(2, () => d.pick([`Read ${WORKSPACE}/src/a.ts`, "npm test", "github: create_issue"])) }
          : {}),
        ...(d.often(0.4) ? { approximate: true } : {}),
      },
      ctx: context(d),
    })),
  },
  /** The rule an "always" answer saves. */
  derive: {
    run: ({ facts, meta, decision }) =>
      derivePermissionRules({ ...facts, mcpClaim: mcpToolClaimOf({ _meta: meta }) }, decision),
    cases: drawn(1500, (d) => {
      const call = toolCall(d);
      return {
        facts: {
          ...(d.often(0.95) ? { kind: d.often(0.95) ? (call.kind ?? d.pick(KINDS)) : "unknown" } : {}),
          ...(call.title === undefined ? {} : { title: call.title }),
          ...(d.often(0.4) ? { command: commandLine(d) } : {}),
          paths: (call.locations ?? []).map((location) => location.path),
          ...context(d),
        },
        ...(call._meta === undefined ? {} : { meta: call._meta }),
        decision: d.pick(["allow", "allow", "deny", "deny", "ask"]),
      };
    }),
  },
  /** A judged rule as the policy carries it, with the hash that is its revision. */
  revision: {
    run: ({ rule, id }) => judgedPolicyRule(rule, id),
    cases: drawn(150, (d) => ({
      rule: {
        match: ruleMatch(d),
        judge: { criterion: d.pick(["only reads", 'says "yes"\n', "é \ud83d\ude00", "a\u2028b", "\\ /"]) },
        ...(d.often(0.3)
          ? {
              mcp: {
                server: "github",
                tool: "get_é",
                ...(d.often(0.5) ? { arguments: d.some(3, () => d.pick(["q", "b", "a"])) } : {}),
              },
            }
          : {}),
        ...(d.often(0.3) ? { network: d.often(0.5) ? { hosts: ["b.example", "a.example"] } : {} } : {}),
        ...(d.often(0.2) ? { advice: d.pick(["outsidePaths", "plans", "elicitations"]) } : {}),
      },
      id: d.pick(["config:0", "sidecar:abc"]),
    })),
  },
  wildcard: { run: (rule) => isWildcardPermissionRule(rule), cases: drawn(250, rule) },
};
