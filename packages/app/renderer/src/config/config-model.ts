/**
 * The Config surface's arithmetic that outlived the flat form (#1367): document paths, the
 * draft-to-patch diff the permission grants' draft model still uses, and the effective
 * permission policy per agent in the daemon's evaluation order.
 *
 * - **A draft is the edited paths and nothing else.** Not a copy of the document: a copy
 *   would have to decide what every untouched key is, which is exactly the decision that
 *   materialises schema defaults into a file nobody asked to rewrite. `patchFrom` drops an
 *   edit that is back to the document's own value.
 * - **An edit to `undefined` deletes the key.** That is `ConfigPatchEntry`'s contract.
 */
import type {
  ConfigPatchEntry,
  EffectiveAgentPolicy,
  EffectiveJudgedRule,
  EffectivePermissionRule,
} from "@orrery/protocol";
import { counted } from "../ui/count.js";

/* ---------------------------------------------------------------- paths -- */

/**
 * One dotted path in the one notation this surface keys everything by: array indices in
 * brackets. Both spellings arrive — the schema writes `agents[]`, a daemon error may say
 * `hosts.1.type` and `config.set` accepts either — and an error keyed one way would sit on
 * no field at all if the fields were keyed the other.
 */
export function normalizePath(path: string): string {
  return path.split(".").reduce<string>((acc, segment) => {
    if (acc === "") return segment;
    return /^\d+$/.test(segment) ? `${acc}[${segment}]` : `${acc}.${segment}`;
  }, "");
}

/** The segments of a path: names as strings, indices as numbers. */
export function segmentsOf(path: string): readonly (string | number)[] {
  const segments: (string | number)[] = [];
  for (const part of path.split(".")) {
    const [name, ...indices] = part.split("[");
    if (name !== undefined && name !== "") segments.push(name);
    for (const index of indices) {
      const digits = index.replaceAll("]", "");
      // `[]` is the schema's "one element of this array" and addresses nothing in a
      // document, so it contributes no segment.
      if (digits !== "") segments.push(Number(digits));
    }
  }
  return segments;
}

/** The value a path addresses in a parsed document, or undefined when nothing is there. */
export function valueAt(root: unknown, path: string): unknown {
  let current = root;
  for (const segment of segmentsOf(path)) {
    if (current === null || current === undefined) return undefined;
    if (typeof segment === "number") {
      if (!Array.isArray(current)) return undefined;
      current = current[segment];
    } else {
      if (typeof current !== "object" || Array.isArray(current)) return undefined;
      current = (current as Record<string, unknown>)[segment];
    }
  }
  return current;
}

/** The last named segment of a path: the key the raw view looks for. */
export function lastSegment(path: string): string {
  const segments = segmentsOf(path);
  for (let i = segments.length - 1; i >= 0; i -= 1) {
    const segment = segments[i];
    if (typeof segment === "string") return segment;
  }
  return path;
}

/* ---------------------------------------------------------------- draft -- */

/** The edited paths of one document. A missing key means "not edited"; `undefined` means "delete". */
export type Draft = ReadonlyMap<string, unknown>;

const same = (a: unknown, b: unknown): boolean => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

/**
 * The patch a draft is, against the document it was made on: the edits that still differ,
 * in the order they were made.
 *
 * An edit back to the document's own value is not a change, which is what makes "N changes"
 * a count of what would be written rather than of what was typed.
 */
export function patchFrom(draft: Draft, parsed: unknown): ConfigPatchEntry[] {
  const entries: ConfigPatchEntry[] = [];
  for (const [path, value] of draft) {
    if (same(value, valueAt(parsed, path))) continue;
    entries.push(value === undefined ? { path } : { path, value });
  }
  return entries;
}

/** "N changes", or "1 change". Sentence case, and a count that is a fact. */
export function changeLabel(count: number): string {
  return counted(count, "change");
}

/* ---------------------------------------------------------- permissions -- */

/** Where a rule came from, in the surface's words rather than the wire's. */
export type PolicySource = "config" | "sidecar" | "default";

/**
 * The three layers, in the order `layerPermissionPolicies` assembles them, each with the
 * heading a surface puts over its rules and a line saying who may edit them.
 *
 * It is a constant rather than three headings written twice because two surfaces draw these
 * rules — the Config surface reads them, the Agents surface's panel writes the middle layer
 * — and a group titled differently on each would read as two different policies. The order
 * here is evaluation order, and grouping by it does not reorder anything: a layer's rules
 * are contiguous because concatenating the layers is what produced the list.
 */
export const POLICY_LAYERS = [
  {
    source: "config",
    title: "From the config",
    /** Hand-curated, so it is edited where it was written (ADR 0009). */
    editable: false,
  },
  {
    source: "sidecar",
    title: 'Written by "allow always"',
    editable: true,
  },
  {
    source: "default",
    title: "Orrery's defaults",
    /** No file behind them, so there is nowhere to link to and nothing to edit (#140). */
    editable: false,
  },
] as const satisfies readonly { source: PolicySource; title: string; editable: boolean }[];

/** One row of an agent's effective policy, in evaluation order, with where it came from. */
export interface PermissionRow {
  /** Its position in the evaluated order, 1-based: first match wins, so the number means something. */
  order: number;
  /**
   * `config`, `sidecar` or `default` — the word on the chip. The sidecar is not the YAML,
   * and `default` is not a document at all: it is the floor `@orrery/agents` appends last
   * (#140), with no file behind it and nothing `config.set` can address. That is the whole
   * reason the wire grew a third word, and a surface that folded it back into `config`
   * would be reporting rules nobody wrote as if a person had written them.
   */
  source: PolicySource;
  /** The rule as a sentence: "allow edit under src". */
  text: string;
  decision: EffectivePermissionRule["decision"];
  addedAt?: string;
  grantedFor?: string;
  /** When a sidecar rule stops deciding (#702); expired rules are not in the effective list. */
  expiresAt?: string;
}

export interface AgentPolicyView {
  agentId: string;
  /** The fallthrough, which is configuration's alone — the sidecar carries none (ADR 0009). */
  default: EffectiveAgentPolicy["default"];
  rows: readonly PermissionRow[];
  /**
   * The plain-language rules (#701), apart from `rows`: they decide nothing in the first-match
   * order, so numbering them among the typed rules would draw a precedence they do not have.
   * Empty from a daemon that does not report them.
   */
  judged: readonly JudgedRow[];
}

/** One plain-language rule, as a surface lists it (#701). */
export interface JudgedRow {
  /** The name the judged lane and a decision record give it, `config:N` or `sidecar:N`. */
  ruleId: string;
  source: Exclude<PolicySource, "default">;
  /** Which calls a judge is asked about at all, as a phrase: "read under docs". */
  gate: string;
  criterion: string;
  addedAt?: string;
  expiresAt?: string;
}

/** A judged rule's gate in words: the same phrase `describeRule` draws, without a decision. */
export function describeGate(match: EffectiveJudgedRule["match"]): string {
  return describeRule({ match, decision: "ask", source: "config" }).replace(/^ask /, "");
}

/** An MCP tool rule's gate in words (#701): the tool by name, and what the judge is shown. */
export function describeMcpGate(mcp: NonNullable<EffectiveJudgedRule["mcp"]>): string {
  const shown = mcp.arguments?.length ? `showing ${mcp.arguments.join(", ")}` : "showing no arguments";
  return `MCP tool ${mcp.server}: ${mcp.tool}, ${shown}`;
}

/**
 * What a rule matches, in words. The match is a set of optional narrowings and the honest
 * rendering of "no narrowings at all" is to say so rather than to draw an empty sentence.
 */
export function describeRule(rule: EffectivePermissionRule): string {
  const match = rule.match;
  const parts: string[] = [match.kind ?? "any tool call"];
  if (match.path !== undefined) parts.push(`at ${match.path}`);
  if (match.pathPrefix !== undefined) parts.push(`under ${match.pathPrefix}`);
  if (match.scope !== undefined) parts.push(`in the ${match.scope}`);
  if (match.titlePattern !== undefined) parts.push(`matching ${match.titlePattern}`);
  if (match.command !== undefined) parts.push(`running ${match.command}`);
  return `${rule.decision} ${parts.join(" ")}`;
}

/** The wire's word for where a rule came from, in the surface's vocabulary. */
function policySource(source: EffectivePermissionRule["source"]): PolicySource {
  if (source === "permissions") return "sidecar";
  if (source === "default") return "default";
  return "config";
}

/** One agent's rows for one layer, in the order they are evaluated in. */
export function rowsFrom(policy: AgentPolicyView, source: PolicySource): readonly PermissionRow[] {
  return policy.rows.filter((row) => row.source === source);
}

/**
 * The effective policy per agent, in the daemon's evaluation order.
 *
 * The order is not re-derived here and must not be: `layerPermissionPolicies` produced it
 * and `decidePermission` matches first-wins down it, so a second opinion in a renderer
 * would be a second answer to "why was this allowed" (`config.ts` in `@orrery/protocol`).
 * What this does is number the rows and name the document each came from.
 */
export function agentPolicies(effective: {
  agents: Readonly<Record<string, EffectiveAgentPolicy>>;
}): readonly AgentPolicyView[] {
  return Object.entries(effective.agents).map(([agentId, policy]) => ({
    agentId,
    default: policy.default,
    rows: policy.rules.map((rule, index) => ({
      order: index + 1,
      // The wire says which *document*; the surface says "sidecar" because that is what the
      // file is called everywhere else in Orrery (ADR 0009). `default` is not a document and
      // keeps its own word, so a floor reads as a floor rather than as config (#140).
      source: policySource(rule.source),
      text: describeRule(rule),
      decision: rule.decision,
      ...(rule.addedAt === undefined ? {} : { addedAt: rule.addedAt }),
      ...(rule.grantedFor === undefined ? {} : { grantedFor: rule.grantedFor }),
      ...(rule.expiresAt === undefined ? {} : { expiresAt: rule.expiresAt }),
    })),
    judged: (policy.judged ?? []).map((rule) => ({
      ruleId: rule.ruleId,
      source: rule.source === "permissions" ? "sidecar" : "config",
      gate: rule.mcp ? describeMcpGate(rule.mcp) : describeGate(rule.match),
      criterion: rule.criterion,
      ...(rule.addedAt === undefined ? {} : { addedAt: rule.addedAt }),
      ...(rule.expiresAt === undefined ? {} : { expiresAt: rule.expiresAt }),
    })),
  }));
}

/* ------------------------------------------------------------- raw view -- */

/**
 * Which line of a document a path is on, 1-based, or undefined when it cannot be found.
 *
 * It is a scan for the key, not a YAML parse: the app may not import a YAML library it
 * does not already have, and the raw view's highlight is a navigation aid rather than a
 * claim about the document's structure. A path whose last key appears nowhere highlights
 * nothing, which is why this answers undefined rather than guessing line 1.
 */
export function lineOfPath(text: string, path: string): number | undefined {
  const key = lastSegment(path);
  const lines = text.split("\n");
  // JSON writes `"key":`, YAML writes `key:` — and a dash may lead the line in both.
  const pattern = new RegExp(`^\\s*(-\\s*)?"?${key.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}"?\\s*:`);
  const index = lines.findIndex((line) => pattern.test(line));
  return index === -1 ? undefined : index + 1;
}

/**
 * Whether plain-language rules can change permission decisions in this build (#701). They can,
 * once the judge is set up (the Config surface's checklist): until then a saved rule is kept and
 * shown but every call it would cover still goes to a person. It follows the daemon's own switch;
 * the setup checklist reads the daemon's answer (`judge.status`) where it has one.
 */
export const PLAIN_RULES_ACTIVE = true;

/** Said wherever plain-language rules are listed: they decide nothing until the judge is set up. */
export const PLAIN_RULES_SETUP_NOTE =
  "Until the judge is set up and turned on (Settings, Plain-language rule judge), every call these would cover goes to a person.";

/** Said where a daemon reports its judge switched off in its build. */
export const PLAIN_RULES_INACTIVE_NOTE =
  "Not active in this version of Orrery. Rules saved here are kept, but they do not change any permission decision yet: every call they would cover still goes to a person.";
