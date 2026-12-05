/**
 * One agent's configured permissions, read from and written to the settings draft (#1365).
 *
 * The rules a person wrote in `agents[].permissions` used to be read-only on Agents, with a
 * link to a Config form that withheld them. They are now edited on Agents › Permissions, as
 * edits on the configuration studio's draft: the same draft the settings form writes, saved
 * through the same review on Configuration, so a permission change is still confirmed there
 * before it is written. Nothing here writes a file.
 *
 * Every edit addresses one key, so a save writes only what changed and keeps the YAML's own
 * comments and order (`StructuredEditorPorts.lowering`).
 */
import type { DocumentPath, EditIntent } from "./structured-form/contracts.js";
import type { RuleDecision, RuleMatch } from "./policy-model.js";

/** A typed rule as the YAML holds it: a match and a decision. */
export interface ConfiguredTypedRule {
  match: RuleMatch;
  decision: RuleDecision;
}

/** A configured rule this panel edits, or one it shows as written (a plain-language rule). */
export type ConfiguredRule =
  { kind: "typed"; index: number; rule: ConfiguredTypedRule } | { kind: "other"; index: number; text: string };

export interface ConfiguredPolicy {
  /** Where the agent sits in `agents`. */
  agentIndex: number;
  /** Whether the agent has a `permissions` mapping to edit inside. */
  present: boolean;
  default?: RuleDecision | undefined;
  rules: readonly ConfiguredRule[];
}

const DECISIONS: readonly string[] = ["allow", "ask", "deny"];
const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** The agent's configured policy in `value`, or nothing when no entry has that id. */
export function configuredPolicy(value: unknown, agentId: string): ConfiguredPolicy | undefined {
  const agents = isObject(value) ? value["agents"] : undefined;
  if (!Array.isArray(agents)) return undefined;
  const agentIndex = agents.findIndex((agent) => isObject(agent) && agent["id"] === agentId);
  if (agentIndex === -1) return undefined;
  const permissions = (agents[agentIndex] as Record<string, unknown>)["permissions"];
  // `null` or a value the schema refuses is replaced whole by the first edit, as an absent key is.
  if (!isObject(permissions)) return { agentIndex, present: false, rules: [] };
  const fallthrough = permissions["default"];
  const written = Array.isArray(permissions["rules"]) ? permissions["rules"] : [];
  const rules = written.map((rule, index): ConfiguredRule => {
    if (
      isObject(rule) &&
      isObject(rule["match"]) &&
      typeof rule["decision"] === "string" &&
      DECISIONS.includes(rule["decision"]) &&
      rule["judge"] === undefined
    )
      return { kind: "typed", index, rule: rule as unknown as ConfiguredTypedRule };
    const criterion = isObject(rule) && isObject(rule["judge"]) ? rule["judge"]["criterion"] : undefined;
    return {
      kind: "other",
      index,
      text: typeof criterion === "string" ? `judged: ${criterion}` : JSON.stringify(rule),
    };
  });
  return {
    agentIndex,
    present: true,
    ...(typeof fallthrough === "string" && DECISIONS.includes(fallthrough)
      ? { default: fallthrough as RuleDecision }
      : {}),
    rules,
  };
}

const permissionsPath = (policy: ConfiguredPolicy): DocumentPath => ["agents", policy.agentIndex, "permissions"];
const rulePath = (policy: ConfiguredPolicy, index: number): DocumentPath => [
  ...permissionsPath(policy),
  "rules",
  index,
];

/** The YAML path a configured rule's field is named by, as `ConfigField` names paths. */
export const configuredRuleBase = (policy: ConfiguredPolicy, index: number): string =>
  `agents[${policy.agentIndex}].permissions.rules[${index}]`;

/** A new rule: ask before reading inside the workspace, the narrowest useful start. */
export const NEW_CONFIGURED_RULE: ConfiguredTypedRule = {
  match: { kind: "read", scope: "workspace" },
  decision: "ask",
};

/** Append a rule, creating `permissions` and `rules` when the agent has neither. */
export function addRule(policy: ConfiguredPolicy, value: unknown, rule = NEW_CONFIGURED_RULE): EditIntent[] {
  if (!policy.present) return [{ kind: "set", path: permissionsPath(policy), value: { rules: [rule] } }];
  const agents = (value as { agents: Record<string, unknown>[] }).agents;
  const permissions = agents[policy.agentIndex]!["permissions"] as Record<string, unknown>;
  if (!Array.isArray(permissions["rules"]))
    return [{ kind: "set", path: [...permissionsPath(policy), "rules"], value: [rule] }];
  return [{ kind: "insert", path: [...permissionsPath(policy), "rules"], index: policy.rules.length, value: rule }];
}

export const removeRule = (policy: ConfiguredPolicy, index: number): EditIntent[] => [
  { kind: "remove", path: rulePath(policy, index) },
];

export const setDecision = (policy: ConfiguredPolicy, index: number, decision: RuleDecision): EditIntent[] => [
  { kind: "set", path: [...rulePath(policy, index), "decision"], value: decision },
];

/** Set or clear one narrowing. An empty value clears the key rather than writing `""`. */
export function setMatch<K extends keyof RuleMatch>(
  policy: ConfiguredPolicy,
  index: number,
  current: RuleMatch,
  key: K,
  value: RuleMatch[K],
): EditIntent[] {
  const path: DocumentPath = [...rulePath(policy, index), "match", key];
  if (value === undefined || value === "") return current[key] === undefined ? [] : [{ kind: "remove", path }];
  return [{ kind: "set", path, value }];
}

/** Set or clear the fallthrough. Clearing it hands the decision back to Orrery's own floor. */
export function setDefault(policy: ConfiguredPolicy, decision: RuleDecision | undefined): EditIntent[] {
  const path: DocumentPath = [...permissionsPath(policy), "default"];
  if (decision === undefined) return policy.default === undefined ? [] : [{ kind: "remove", path }];
  if (!policy.present) return [{ kind: "set", path: permissionsPath(policy), value: { default: decision } }];
  return [{ kind: "set", path, value: decision }];
}
