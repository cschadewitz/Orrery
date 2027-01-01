/**
 * The judged lane (#702): where a plain-language rule gets to allow one call.
 *
 * A judged rule (`JudgedPermissionRuleSchema` in `@orrery/core`) has a deterministic `match` and
 * a criterion a judge applies (#701's `judgePermission`). The typed rules decide first and as
 * before; this only ever turns their `ask` or `deny` into an `allow` for this one call, and only
 * inside hard boundaries checked here in code before any judge is asked
 * (`docs/preparation/review-judge-701/plain-language-rules.md`, section 3):
 *
 * - Orrery's protected paths deny ahead of everything, judged or not;
 * - any typed `deny` or `ask` rule that matches the call anywhere in the policy closes the lane
 *   (`hard-boundary`), so a judge never overrides a restriction a person wrote, whatever the
 *   rule order;
 * - the call must be inside the safe envelope (`outside-envelope` otherwise): a known
 *   read-only kind (`read`, `search`), not command-like, with every target a single regular
 *   file Orrery itself resolved inside the workspace and outside every protected path
 *   (`verifyPlainRuleTargets`);
 * - the targets are checked on the daemon's own file system, so the lane is open only for a
 *   session whose host is positively local; a remote host's files are not what the daemon
 *   sees, and checking these would verify nothing about them (#702 review);
 * - after an allow, the policy is read again: the rule must still be there with the same id and
 *   revision, still match, no restriction may have appeared, and the targets are verified
 *   again and must be the very files the judge was shown (same real paths, same file-system
 *   identities), not merely files that are still eligible. Anything else and the typed answer
 *   stands.
 *
 * The judge sees only the candidate rules' criteria and Orrery's own description of the call
 * (kind, title, the verified workspace-relative locations). Every failure is no match: the
 * typed rules, or the default, decide, and nothing is ever denied by a judge.
 *
 * The lane is off unless a session is given a judge. Turning it on is a setting (#701).
 */
import {
  JUDGED_ADVICE_CLASSES,
  type JudgedAdviceKind,
  type JudgedDecision,
  type JudgedPolicyRule,
  type PermissionExplanation,
  type PermissionPolicy,
} from "@orrery/core";
import { callFacts, explainPermission, type PermissionEvalContext } from "./permissions.js";
import { asPolicyCall, type PolicyCall, type PolicyCallInput } from "./policy-call.js";
import {
  DEFAULT_PLAIN_RULE_LIMITS,
  PLAIN_RULE_JUDGED_KINDS,
  PLAIN_RULE_REASONS,
  type JudgePermission,
  type PlainRuleJudgeInput,
  type PlainRuleJudgeOutcome,
} from "./review-judge/plain-rule.js";
import { verifyPlainRuleTargets, type PlainRuleTargetIo } from "./verified-targets.js";

export interface JudgedLaneOptions {
  /** #701's judge. It never throws; a throw here is treated as `unavailable`. */
  judge: JudgePermission;
  /**
   * The experimental `command` judge (#701 per-kind switches): asked about a command the agent asks to run, for a
   * recommendation recorded with the ask. It never allows: the person still answers.
   */
  command?: JudgePermission | undefined;
  /** The policy as it is now, read again after the verdict and before answering. */
  reload: () => Promise<PermissionPolicy>;
  /**
   * Whether reads and searches may be allowed through this lane (default `true`). `false` for an agent's own
   * permission ask, whose operation the agent carries out itself (#701 activation review): Orrery cannot show it reads
   * the file the judge was shown, so the person is asked. Command advice still runs; it allows nothing.
   */
  reads?: boolean;
  /**
   * Whether the session's tool calls run on the daemon's own machine. Only then are the targets
   * the check resolves the ones the agent reads; anything else keeps the lane closed.
   */
  localHost: boolean;
  /** Tests only: the file system the target check reads. */
  io?: PlainRuleTargetIo;
  /**
   * Replaces the session's secret values in a text; a change means the text held one (#701 review). Required: every
   * string the judge would be sent is checked first (`disclosable`), and a call holding a secret is not sent.
   */
  redact: (text: string) => string;
}

/**
 * Whether everything a judge would be sent for one call can go as it is (#701 activation review): every string in
 * the whole input, the criteria and the action's kind, title, locations, command and MCP request alike, and every
 * object key, is checked against the session's known secret values. One holding a secret would reach the provider
 * only redacted, so the judge would not see what it decides about: the call is not sent and the person is asked
 * (`outside-envelope`). Nesting past a fixed depth, or a value that is not plain data, is not sent either.
 */
export function disclosable(input: PlainRuleJudgeInput, redact: (text: string) => string): boolean {
  const clean = (text: string): boolean => {
    try {
      return redact(text) === text;
    } catch {
      return false;
    }
  };
  const safe = (value: unknown, depth: number): boolean => {
    if (depth > 32) return false;
    if (typeof value === "string") return clean(value);
    if (value === undefined || value === null || typeof value === "number" || typeof value === "boolean") return true;
    if (Array.isArray(value)) return value.every((v) => safe(v, depth + 1));
    if (typeof value === "object")
      return Object.entries(value as Record<string, unknown>).every(([k, v]) => clean(k) && safe(v, depth + 1));
    return false;
  };
  return safe(input, 0);
}

/** Orrery's own words for a read or search it verified, from the verified workspace-relative targets only. */
function orreryLabel(kind: string, locations: readonly string[]): string {
  return `${kind === "search" ? "Search" : "Read"} ${locations.join(", ")}`;
}

/**
 * Decides one call with the judged lane open: the typed answer, or an allow once by a judged rule. `bound` is the
 * file-system identities (`dev:ino`) of the targets the caller has already bound its own I/O to, index-aligned with
 * the call's locations (Orrery's file gate, #701 activation review). When given, the files the lane verifies and shows
 * the judge must be exactly those, before the judge is asked and again after its verdict; so the file the judge was
 * shown, the file the decision covers and the file the I/O opens (checked again on the descriptor) are one.
 */
export type JudgedLane = (
  policy: PermissionPolicy,
  request: PolicyCallInput,
  ctx: PermissionEvalContext | undefined,
  signal: AbortSignal,
  bound?: readonly string[],
) => Promise<PermissionExplanation>;

export function judgedLane(options: JudgedLaneOptions): JudgedLane {
  return async (policy, asked, ctx, signal, bound) => {
    const request = asPolicyCall(asked);
    const typed = explainPermission(policy, request, ctx);
    // Protected paths and a typed allow need no judge: the one can't be opened, the other is
    // already the most a judged rule could give.
    if (typed.basis === "protected" || typed.decision === "allow") return typed;
    if (!options.localHost) {
      if (options.reads === false) return typed;
      const remote = gate(policy, request, ctx, options.io, false);
      return remote.state === "closed" && remote.verdict ? { ...typed, judged: { verdict: remote.verdict } } : typed;
    }
    if (options.command && typed.decision === "ask") {
      const advice = await adviseCommand(options.command, policy, request, ctx, signal, options.redact);
      if (advice) return { ...typed, judged: advice };
    }
    if (options.reads === false) return typed;
    const first = gate(policy, request, ctx, options.io);
    if (first.state === "closed") return first.verdict ? { ...typed, judged: { verdict: first.verdict } } : typed;
    // The judge is shown only the files the caller's I/O is bound to: anything else is not what would be read.
    if (bound !== undefined && !sameList(first.identities, bound))
      return { ...typed, judged: { verdict: "outside-envelope" } };
    const input: PlainRuleJudgeInput = {
      rules: first.candidates.map((r) => ({
        ruleId: r.ruleId,
        ruleRevision: r.ruleRevision,
        criterion: r.criterion,
      })),
      // Both are false here: the gate closed the lane otherwise. The judge checks again.
      restrictions: { deny: false, ask: false },
      action: {
        kind: first.callKind,
        // Orrery's own label from the verified targets, never the agent's title (#701 activation review).
        title: orreryLabel(first.callKind, first.locations),
        locations: first.locations,
        inWorkspace: true,
        targetsVerified: true,
      },
    };
    if (!disclosable(input, options.redact)) return { ...typed, judged: { verdict: "outside-envelope" } };
    let outcome: PlainRuleJudgeOutcome;
    try {
      outcome = await options.judge(input, signal);
    } catch {
      return { ...typed, judged: { verdict: "unavailable" } };
    }
    const said: JudgedDecision = {
      verdict: outcome.verdict,
      ...(outcome.reasonCode ? { reasonCode: outcome.reasonCode } : {}),
      ...advised(outcome),
      judgeConfigRef: outcome.judgeConfigRef,
    };
    if (outcome.outcome !== "allow" || signal.aborted) return { ...typed, judged: said };
    const allowed = first.candidates.find(
      (r) => r.ruleId === outcome.ruleId && r.ruleRevision === outcome.ruleRevision,
    );
    // An allow must name a rule that was sent, at the revision sent.
    if (!allowed) return { ...typed, judged: { ...said, verdict: "malformed" } };
    // The wait may have been long: the rule, the restrictions and the targets are checked again
    // against the policy as it is now, before the answer (#701 design, section 5).
    let now: PermissionPolicy;
    try {
      now = await options.reload();
    } catch {
      return { ...typed, judged: { ...said, verdict: "unavailable" } };
    }
    if (signal.aborted) return { ...typed, judged: said };
    const after = explainPermission(now, request, ctx);
    if (after.basis === "protected" || after.decision === "allow") return after;
    const again = gate(now, request, ctx, options.io);
    const still =
      again.state === "open" &&
      again.candidates.some((r) => r.ruleId === allowed.ruleId && r.ruleRevision === allowed.ruleRevision) &&
      // The allow is for the files the judge was shown: the same ones, not ones still eligible.
      sameList(again.locations, first.locations) &&
      sameList(again.identities, first.identities) &&
      (bound === undefined || sameList(again.identities, bound));
    if (!still) return { ...after, judged: { ...said, verdict: "changed-since" } };
    return {
      decision: "allow",
      basis: "judged",
      judged: { ...said, ruleId: allowed.ruleId, ruleRevision: allowed.ruleRevision },
    };
  };
}

/**
 * Whether a judged allow still holds for `request` under `policy` (#701 activation review): the same check the lane
 * made before asking the judge, on the same canonical request, against the policy as it is now. A typed allow
 * stands; otherwise no typed deny, ask or protected path may hold for the call anywhere in the policy, the allowing
 * rule must still be there at the same revision and still match, and the targets must verify again as the very
 * files allowed (`identities`), with every eligibility rule the judge relied on. The caller runs it in the step that
 * starts the I/O.
 */
export function judgedAllowStillHolds(
  policy: PermissionPolicy,
  input: PolicyCallInput,
  ctx: PermissionEvalContext | undefined,
  rule: { readonly ruleId: string; readonly ruleRevision: string },
  identities: readonly string[],
  io?: PlainRuleTargetIo,
): boolean {
  const request = asPolicyCall(input);
  const typed = explainPermission(policy, request, ctx);
  if (typed.basis === "protected" || typed.decision === "deny") return false;
  if (typed.decision === "allow") return true;
  const again = gate(policy, request, ctx, io);
  return (
    again.state === "open" &&
    again.candidates.some((r) => r.ruleId === rule.ruleId && r.ruleRevision === rule.ruleRevision) &&
    sameList(again.identities, identities)
  );
}

/** What a judge that only advises adds to a covered verdict: it is a recommendation, by this rule. */
function advised(outcome: PlainRuleJudgeOutcome): Pick<JudgedDecision, "advisory" | "ruleId"> {
  return outcome.outcome === "advise" ? { advisory: true, ...(outcome.ruleId ? { ruleId: outcome.ruleId } : {}) } : {};
}

type Gate =
  | { state: "closed"; verdict?: string }
  | {
      state: "open";
      candidates: NonNullable<PermissionPolicy["judged"]>;
      callKind: string;
      /** The verified real paths, workspace-relative: what the judge sees. */
      locations: readonly string[];
      /** Their file-system identities, which the allow is bound to. */
      identities: readonly string[];
    };

function sameList(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

/**
 * Whether the judged lane is open for this call under `policy`, and which judged rules it would
 * ask about, in order. Closed without a verdict when no judged rule's match holds: the lane
 * never looked, so nothing is recorded.
 */
function gate(
  policy: PermissionPolicy,
  request: PolicyCall,
  ctx: PermissionEvalContext | undefined,
  io: PlainRuleTargetIo | undefined,
  verify = true,
): Gate {
  const { kind, commandLike, claimed, matches, titleForms } = callFacts(request, ctx);
  // A rule about one relayed MCP tool is the MCP lane's alone (#701): its match is deliberately empty.
  // So is a network rule the network lane's alone (#1184).
  const candidates = (policy.judged ?? []).filter(
    (rule) =>
      rule.mcp === undefined && rule.network === undefined && rule.advice === undefined && matches(rule.match, "allow"),
  );
  if (candidates.length === 0) return { state: "closed" };
  // Any typed deny or ask that holds for the call, wherever it sits, closes the lane. A
  // command rule is a restriction on a command-like call, which is outside the envelope anyway.
  const restricted = policy.rules.some(
    (rule) =>
      rule.decision !== "allow" &&
      (rule.match.command !== undefined
        ? commandLike
        : matches(rule.match, rule.decision) ||
          matches(rule.match, rule.decision, true) ||
          titleForms.some((form) => matches(rule.match, rule.decision, false, form))),
  );
  if (restricted) return { state: "closed", verdict: "hard-boundary" };
  if (policy.commandsRestricted === true) return { state: "closed", verdict: "hard-boundary" };
  // A call claiming an MCP tool Orrery cannot verify is never allowed by anything (#1021).
  if (claimed || commandLike || !PLAIN_RULE_JUDGED_KINDS.has(kind))
    return { state: "closed", verdict: "outside-envelope" };
  if (!verify) return { state: "closed", verdict: "outside-envelope" };
  const check = verifyPlainRuleTargets({
    kind,
    locations: [...request.locations],
    workspaceCwd: ctx?.workspaceCwd,
    protectedPaths: ctx?.protectedPaths,
    ...(io ? { io } : {}),
  });
  if (!check.targetsVerified) return { state: "closed", verdict: "outside-envelope" };
  return { state: "open", candidates, callKind: kind, locations: check.locations, identities: check.identities };
}

/* ------------------------------------------------------------------------------------------------ *
 * The experimental classes (#701 per-kind switches, Cal on #701, 2026-11-23). Each is off unless the
 * owner turns it on in `review.plainRules.experimental.kinds` and grants its own disclosure, and each
 * keeps the same hard boundaries as the read lane: protected paths, any typed deny or ask that holds
 * for the call, an unreadable layer, and a policy read again after the verdict. A judge's yes allows
 * one operation once and is never saved as a standing grant.
 * ------------------------------------------------------------------------------------------------ */

/** Whether any typed restriction holds for the call, or a layer could not be read: the lane stays closed. */
function restricted(policy: PermissionPolicy, facts: ReturnType<typeof callFacts>): boolean {
  if (policy.commandsRestricted === true) return true;
  return policy.rules.some(
    (rule) =>
      rule.decision !== "allow" &&
      (rule.match.command !== undefined
        ? facts.commandLike
        : facts.matches(rule.match, rule.decision) ||
          facts.matches(rule.match, rule.decision, true) ||
          facts.titleForms.some((form) => facts.matches(rule.match, rule.decision, false, form))),
  );
}

/** The command text an `execute` ask carries, as the agent wrote it; the title when it sent none. */
function commandText(request: PolicyCall): string {
  const raw = request.input;
  const command = raw !== null && typeof raw === "object" ? (raw as { command?: unknown }).command : undefined;
  if (typeof command === "string" && command !== "") return command;
  if (Array.isArray(command) && command.every((part) => typeof part === "string")) return command.join(" ");
  return request.title;
}

/**
 * A recommendation on a command the agent asks to run (`command`, advisory). Undefined when no judged rule names
 * `execute` for it, or the lane is closed; otherwise the judge's verdict, marked advisory. The typed answer stands.
 */
async function adviseCommand(
  judge: JudgePermission,
  policy: PermissionPolicy,
  request: PolicyCall,
  ctx: PermissionEvalContext | undefined,
  signal: AbortSignal,
  redact: (text: string) => string,
): Promise<JudgedDecision | undefined> {
  const facts = callFacts(request, ctx);
  if (facts.kind !== "execute" || facts.claimed) return undefined;
  const candidates = (policy.judged ?? []).filter(
    (rule) =>
      rule.mcp === undefined &&
      rule.network === undefined &&
      rule.advice === undefined &&
      rule.match.kind === "execute" &&
      facts.matches(rule.match, "allow"),
  );
  if (candidates.length === 0) return undefined;
  const base = { kind: "command" as const, advisory: true };
  if (restricted(policy, facts)) return { ...base, verdict: "hard-boundary" };
  const command = commandText(request);
  if (command === "") return { ...base, verdict: "outside-envelope" };
  const input: PlainRuleJudgeInput = {
    rules: candidates.map((r) => ({ ruleId: r.ruleId, ruleRevision: r.ruleRevision, criterion: r.criterion })),
    restrictions: { deny: false, ask: false },
    action: {
      kind: "execute",
      // Orrery's own label: the agent's title is not sent (#701 activation review). The command is what is judged.
      title: "Run a command",
      locations: [],
      inWorkspace: false,
      targetsVerified: false,
      command,
    },
  };
  // Advice authorizes nothing, but it still sends the command to the judge: one holding a session secret is not
  // sent (#701 review).
  if (!disclosable(input, redact)) return { ...base, verdict: "outside-envelope" };
  let outcome: PlainRuleJudgeOutcome;
  try {
    outcome = await judge(input, signal);
  } catch {
    return { ...base, verdict: "unavailable" };
  }
  return {
    ...base,
    verdict: outcome.verdict,
    ...(outcome.outcome === "advise" && outcome.ruleId ? { ruleId: outcome.ruleId } : {}),
    ...(outcome.reasonCode ? { reasonCode: outcome.reasonCode } : {}),
    judgeConfigRef: outcome.judgeConfigRef,
  };
}

/** What an experimental lane answered: allowed once, or not, with what the judge said for the record. */
export type JudgedOperation =
  | {
      readonly allowed: true;
      readonly judged: JudgedDecision;
      /** Whether the allowing rule is still in `policy`, at the same revision: checked again at dispatch. */
      readonly stillCovered: (policy: PermissionPolicy) => boolean;
    }
  | { readonly allowed: false; readonly judged?: JudgedDecision };

/**
 * The `edits` class: advice on a write Orrery's own file gate performs (`fs/writeTextFile`), when the typed answer
 * is `ask` (#701 review). A verified path shows which file a write targets, not what it changes, and the
 * coordinator cannot tell whether a free-form criterion depends only on the path; so the judge's verdict is
 * recorded as a recommendation and the person still answers, as for commands. Only a judged rule naming kind
 * `edit` is asked about, the target must be one existing regular file Orrery resolves inside the workspace and
 * outside every protected path (read-only ones included), and only on the daemon's own machine. Undefined when no
 * rule applies; otherwise the verdict, marked advisory. It never allows anything.
 */
export function judgedEditAdvice(options: {
  judge: JudgePermission;
  localHost: boolean;
  /** The typed answer for the write under a policy: what the file gate decides by. */
  explain: (policy: PermissionPolicy) => PermissionExplanation;
  io?: PlainRuleTargetIo;
  /** Replaces the session's secret values in a text; a change means the text held one (`disclosable`). */
  redact: (text: string) => string;
}): (
  policy: PermissionPolicy,
  write: { request: PolicyCallInput; ctx: PermissionEvalContext | undefined },
  signal: AbortSignal,
) => Promise<JudgedDecision | undefined> {
  const base = { kind: "edit" as const, advisory: true };
  return async (policy, write, signal) => {
    if (!options.localHost) return undefined;
    if (options.explain(policy).decision !== "ask") return undefined;
    const facts = callFacts(write.request, write.ctx);
    const candidates = (policy.judged ?? []).filter(
      (rule) =>
        rule.mcp === undefined &&
        rule.network === undefined &&
        rule.advice === undefined &&
        rule.match.kind === "edit" &&
        facts.matches(rule.match, "allow"),
    );
    if (candidates.length === 0) return undefined;
    if (facts.kind !== "edit" || facts.claimed || facts.commandLike || restricted(policy, facts))
      return { ...base, verdict: "hard-boundary" };
    const check = verifyPlainRuleTargets({
      kind: "edit",
      locations: [...asPolicyCall(write.request).locations],
      workspaceCwd: write.ctx?.workspaceCwd,
      protectedPaths: write.ctx?.protectedPaths,
      ...(options.io ? { io: options.io } : {}),
    });
    if (!check.targetsVerified) return { ...base, verdict: "outside-envelope" };
    const input: PlainRuleJudgeInput = {
      rules: candidates.map((r) => ({ ruleId: r.ruleId, ruleRevision: r.ruleRevision, criterion: r.criterion })),
      restrictions: { deny: false, ask: false },
      action: {
        kind: "edit",
        // Orrery's own words for its own operation, with the verified path: never the absolute path.
        title: `Write ${check.locations[0]!}`,
        locations: check.locations,
        inWorkspace: true,
        targetsVerified: true,
      },
    };
    if (!disclosable(input, options.redact)) return { ...base, verdict: "outside-envelope" };
    let outcome: PlainRuleJudgeOutcome;
    try {
      outcome = await options.judge(input, signal);
    } catch {
      return { ...base, verdict: "unavailable" };
    }
    return {
      ...base,
      verdict: outcome.verdict,
      ...(outcome.ruleId ? { ruleId: outcome.ruleId, ruleRevision: outcome.ruleRevision } : {}),
      ...(outcome.reasonCode ? { reasonCode: outcome.reasonCode } : {}),
      judgeConfigRef: outcome.judgeConfigRef,
    };
  };
}

/**
 * The `mcpCalls` class: a tool call to an MCP server Orrery itself runs and relays, when the typed answer is `ask`.
 * The server, tool and arguments are Orrery's own facts about this one request. Only a judged rule whose `mcp` names
 * this exact server and tool, as identifiers and never through the display title, is asked about (#701 review).
 * The judge sees only the top-level arguments those rules list, as they will be sent; if a session secret is among
 * them, the judge would not see what is sent, so the person is asked instead. After an allow, the policy is read
 * again: the typed answer must still be `ask` and the rule must still be there at the same revision.
 */
export function judgedMcpLane(options: {
  judge: JudgePermission;
  reload: () => Promise<PermissionPolicy>;
  /** The typed answer for the relayed call under a policy: what the relay decides by. */
  explain: (policy: PermissionPolicy) => PermissionExplanation;
  /** Replaces the session's secret values in a text; a change means the text held one. */
  redact: (text: string) => string;
}): (
  policy: PermissionPolicy,
  call: {
    server: string;
    tool: string;
    arguments: unknown;
    request: PolicyCallInput;
    ctx: PermissionEvalContext | undefined;
  },
  signal: AbortSignal,
) => Promise<JudgedOperation> {
  const base = { kind: "mcp" as const };
  const look = (
    policy: PermissionPolicy,
    call: {
      server: string;
      tool: string;
      request: PolicyCallInput;
      ctx?: PermissionEvalContext | undefined;
    },
  ) => {
    const facts = callFacts(call.request, call.ctx);
    const candidates = (policy.judged ?? []).filter(
      (rule) =>
        rule.mcp !== undefined &&
        rule.mcp.server === call.server &&
        rule.mcp.tool === call.tool &&
        Object.entries(rule.match).every(([k, v]) => v === undefined || (k === "kind" && v === "other")),
    );
    if (candidates.length === 0) return { state: "none" as const };
    if (facts.claimed || restricted(policy, facts)) return { state: "closed" as const, verdict: "hard-boundary" };
    return { state: "open" as const, candidates };
  };
  /** Whether the call is still one this lane may allow, under `policy`, by the same rule: the whole first check. */
  const eligible = (policy: PermissionPolicy, call: Parameters<typeof look>[1], rule: JudgedPolicyRule): boolean => {
    if (options.explain(policy).decision !== "ask") return false;
    const again = look(policy, call);
    return again.state === "open" && again.candidates.some((r) => sameRule(r, rule));
  };
  return async (policy, call, signal) => {
    if (options.explain(policy).decision !== "ask") return { allowed: false };
    const first = look(policy, call);
    if (first.state === "none") return { allowed: false };
    if (first.state === "closed") return { allowed: false, judged: { ...base, verdict: first.verdict } };
    // Each rule is judged against only the arguments it lists (#701 review): rules listing the same
    // names share one call, in rule order, and no rule is shown another's projection.
    const groups = new Map<string, JudgedPolicyRule[]>();
    for (const rule of first.candidates) {
      const key = JSON.stringify([...new Set(rule.mcp?.arguments ?? [])].sort());
      groups.set(key, [...(groups.get(key) ?? []), rule]);
    }
    let said: JudgedDecision | undefined;
    for (const [key, rules] of groups) {
      if (signal.aborted) break;
      const args = disclosedArguments(call.arguments, JSON.parse(key) as string[], options.redact);
      // Evidence these rules need cannot be shown safely: they are left to the person.
      if (args === undefined) {
        said ??= { ...base, verdict: "outside-envelope" };
        continue;
      }
      const input: PlainRuleJudgeInput = {
        rules: rules.map((r) => ({ ruleId: r.ruleId, ruleRevision: r.ruleRevision, criterion: r.criterion })),
        restrictions: { deny: false, ask: false },
        action: {
          kind: "other",
          title: `${call.server}: ${call.tool}`,
          locations: [],
          inWorkspace: false,
          // Orrery runs this server and relays this request: the identity is its own, not the agent's claim.
          targetsVerified: true,
          mcp: { server: call.server, tool: call.tool, arguments: args },
        },
      };
      // The whole description, server and tool names included, not only the arguments.
      if (!disclosable(input, options.redact)) {
        said ??= { ...base, verdict: "outside-envelope" };
        continue;
      }
      let outcome: PlainRuleJudgeOutcome;
      try {
        outcome = await options.judge(input, signal);
      } catch {
        said = { ...base, verdict: "unavailable" };
        continue;
      }
      said = {
        ...base,
        verdict: outcome.verdict,
        ...(outcome.reasonCode ? { reasonCode: outcome.reasonCode } : {}),
        ...advised(outcome),
        judgeConfigRef: outcome.judgeConfigRef,
      };
      if (outcome.outcome !== "allow" || signal.aborted) continue;
      const allowed = rules.find((r) => r.ruleId === outcome.ruleId && r.ruleRevision === outcome.ruleRevision);
      if (!allowed) return { allowed: false, judged: { ...said, verdict: "malformed" } };
      let now: PermissionPolicy;
      try {
        now = await options.reload();
      } catch {
        return { allowed: false, judged: { ...said, verdict: "unavailable" } };
      }
      if (signal.aborted) return { allowed: false, judged: said };
      if (!eligible(now, call, allowed)) return { allowed: false, judged: { ...said, verdict: "changed-since" } };
      return {
        allowed: true,
        judged: { ...said, ruleId: allowed.ruleId, ruleRevision: allowed.ruleRevision },
        // At the handoff: the whole first check again, against the policy as it is then.
        stillCovered: (p) => eligible(p, call, allowed),
      };
    }
    return said ? { allowed: false, judged: said } : { allowed: false };
  };
}

/** One network access an agent asks for, as Orrery read it from the ask: what the network lane decides. */
export interface JudgedNetworkCall {
  /** The host, as the ask names it. Compared case-insensitively with a rule's `hosts`. */
  host: string;
  /** The protocol, such as `https`. */
  protocol: string;
  /** The access as the policy decides it: kind `fetch`, no command. */
  request: PolicyCallInput;
  ctx: PermissionEvalContext | undefined;
}

/**
 * The `networkHosts` class (#1184 Codex, #1150 Claude SDK): network access an agent asks for, when the typed answer
 * is `ask`. The judge is shown only the host and protocol Orrery read from the ask, never a URL path or the command
 * the access is for, and only judged rules with `network` are asked about (a rule listing `hosts` only for a host
 * it lists). A covered verdict allows that one access once: the route answers with a one-time allow, never the
 * host amendment an agent may propose, so the next access asks again. The hard boundaries are the other classes':
 * any typed deny or ask that holds for the access, or an unreadable layer, closes the lane (`hard-boundary`); a
 * description holding a session secret is not sent (`outside-envelope`); after an allow the policy is read again
 * and the whole first check must still hold, and `stillCovered` repeats it at the handoff.
 */
export function judgedNetworkLane(options: {
  judge: JudgePermission;
  reload: () => Promise<PermissionPolicy>;
  /** The typed answer for the access under a policy: what the route decides by. */
  explain: (policy: PermissionPolicy) => PermissionExplanation;
  /** Replaces the session's secret values in a text; a change means the text held one. */
  redact: (text: string) => string;
}): (policy: PermissionPolicy, call: JudgedNetworkCall, signal: AbortSignal) => Promise<JudgedOperation> {
  const base = { kind: "network" as const };
  const look = (policy: PermissionPolicy, call: JudgedNetworkCall) => {
    const facts = callFacts(call.request, call.ctx);
    const host = call.host.toLowerCase();
    const candidates = (policy.judged ?? []).filter(
      (rule) =>
        rule.network !== undefined &&
        rule.mcp === undefined &&
        Object.entries(rule.match).every(([k, v]) => v === undefined || (k === "kind" && v === "fetch")) &&
        (rule.network.hosts === undefined || rule.network.hosts.some((h) => h.toLowerCase() === host)),
    );
    if (candidates.length === 0) return { state: "none" as const };
    // Only a plain access Orrery read: not a command, not a claimed MCP tool, of kind `fetch`.
    if (facts.kind !== "fetch" || facts.claimed || facts.commandLike)
      return { state: "closed" as const, verdict: "outside-envelope" };
    if (restricted(policy, facts)) return { state: "closed" as const, verdict: "hard-boundary" };
    return { state: "open" as const, candidates };
  };
  const eligible = (policy: PermissionPolicy, call: JudgedNetworkCall, rule: JudgedPolicyRule): boolean => {
    if (options.explain(policy).decision !== "ask") return false;
    const again = look(policy, call);
    return again.state === "open" && again.candidates.some((r) => sameRule(r, rule));
  };
  return async (policy, call, signal) => {
    if (options.explain(policy).decision !== "ask") return { allowed: false };
    const first = look(policy, call);
    if (first.state === "none") return { allowed: false };
    if (first.state === "closed") return { allowed: false, judged: { ...base, verdict: first.verdict } };
    const input: PlainRuleJudgeInput = {
      rules: first.candidates.map((r) => ({ ruleId: r.ruleId, ruleRevision: r.ruleRevision, criterion: r.criterion })),
      restrictions: { deny: false, ask: false },
      action: {
        kind: "fetch",
        // Orrery's own words from the host and protocol it read, never the agent's title.
        title: `Network access to ${call.host} (${call.protocol})`,
        locations: [],
        inWorkspace: false,
        // The host is Orrery's reading of the ask's own structured field, not the agent's title.
        targetsVerified: true,
        network: { host: call.host, protocol: call.protocol },
      },
    };
    if (!disclosable(input, options.redact))
      return { allowed: false, judged: { ...base, verdict: "outside-envelope" } };
    let outcome: PlainRuleJudgeOutcome;
    try {
      outcome = await options.judge(input, signal);
    } catch {
      return { allowed: false, judged: { ...base, verdict: "unavailable" } };
    }
    const said: JudgedDecision = {
      ...base,
      verdict: outcome.verdict,
      ...(outcome.reasonCode ? { reasonCode: outcome.reasonCode } : {}),
      ...advised(outcome),
      judgeConfigRef: outcome.judgeConfigRef,
    };
    if (outcome.outcome !== "allow" || signal.aborted) return { allowed: false, judged: said };
    const allowed = first.candidates.find(
      (r) => r.ruleId === outcome.ruleId && r.ruleRevision === outcome.ruleRevision,
    );
    if (!allowed) return { allowed: false, judged: { ...said, verdict: "malformed" } };
    let now: PermissionPolicy;
    try {
      now = await options.reload();
    } catch {
      return { allowed: false, judged: { ...said, verdict: "unavailable" } };
    }
    if (signal.aborted) return { allowed: false, judged: said };
    if (!eligible(now, call, allowed)) return { allowed: false, judged: { ...said, verdict: "changed-since" } };
    return {
      allowed: true,
      judged: { ...said, ruleId: allowed.ruleId, ruleRevision: allowed.ruleRevision },
      stillCovered: (p) => eligible(p, call, allowed),
    };
  };
}

const sameRule = (a: JudgedPolicyRule, b: JudgedPolicyRule): boolean =>
  a.ruleId === b.ruleId && a.ruleRevision === b.ruleRevision;

/**
 * The arguments a judge may see for a relayed tool call (#701 review): only the top-level `names` one
 * group of rules lists, with their values exactly as they will be sent, as a JSON object string.
 * `undefined` when that cannot be shown safely: arguments that are not an object while a name is
 * listed, or a listed name or value holding a session secret, which the judge could only see
 * redacted. Each name and every string inside each value is checked before serialization, and the
 * serialized text once more, as defense in depth. The person decides those instead.
 */
function disclosedArguments(
  args: unknown,
  names: readonly string[],
  redact: (text: string) => string,
): string | undefined {
  if (names.length === 0) return "{}";
  if (args === null || typeof args !== "object" || Array.isArray(args)) return undefined;
  const clean = (text: string): boolean => redact(text) === text;
  const safe = (value: unknown, depth: number): boolean => {
    if (depth > 32) return false;
    if (typeof value === "string") return clean(value);
    if (value === null || typeof value === "number" || typeof value === "boolean") return true;
    if (Array.isArray(value)) return value.every((v) => safe(v, depth + 1));
    if (typeof value === "object")
      return Object.entries(value as Record<string, unknown>).every(([k, v]) => clean(k) && safe(v, depth + 1));
    return false;
  };
  const picked: Record<string, unknown> = {};
  for (const name of names) {
    if (!clean(name)) return undefined;
    if (!Object.prototype.hasOwnProperty.call(args, name)) continue;
    const value = (args as Record<string, unknown>)[name];
    if (!safe(value, 0)) return undefined;
    picked[name] = value;
  }
  let text: string;
  try {
    text = JSON.stringify(picked);
  } catch {
    return undefined;
  }
  return clean(text) ? text : undefined;
}

/**
 * The judge's note a permission ask carries (#701; `JudgeAskNoteSchema` in `@orrery/protocol`), from what a lane
 * decided: the verdict, the class asked about, whether it is a recommendation, and only what still holds for that
 * verdict. A reason code is kept only when it belongs to the verdict's own family, and the rule only with
 * `covered`: a favourable verdict that a later check overturned (`changed-since`, `malformed`, `unavailable`)
 * keeps neither, so the note never repeats "your rule covers this" about a call it no longer covers. Never the
 * rule's revision (a content digest) or which judge configuration decided: as on `agent.permission`.
 */
export function askJudgeNote(judged: JudgedDecision): Record<string, unknown> {
  const family = (PLAIN_RULE_REASONS as Readonly<Record<string, readonly string[]>>)[judged.verdict];
  const reasonFits = judged.reasonCode !== undefined && family !== undefined && family.includes(judged.reasonCode);
  return {
    verdict: judged.verdict,
    ...(judged.kind ? { kind: judged.kind } : {}),
    ...(judged.advisory ? { advisory: true } : {}),
    ...(reasonFits ? { reasonCode: judged.reasonCode } : {}),
    ...(judged.verdict === "covered" && judged.ruleId ? { ruleId: judged.ruleId } : {}),
  };
}

/**
 * The advice kinds (#1151, #1152): a recommendation on one ask Orrery describes itself, by the judged rules whose
 * `advice` names that kind. Advice only: it allows, answers and blocks nothing, so no typed rule closes it, and the
 * caller only shows or records it. `evidence` is Orrery's own description of the ask, built by the caller from its
 * facts; parts of it may be agent- or server-controlled text, which the judge screens and bounds. Undefined when no
 * rule names the kind; otherwise the verdict, marked advisory. Nothing holding a session secret is sent.
 */
export function judgedAdvice(options: {
  judge: JudgePermission;
  /** Replaces the session's secret values in a text; a change means the text held one. */
  redact: (text: string) => string;
}): (
  policy: PermissionPolicy,
  ask: { about: JudgedAdviceKind; title: string; evidence: Record<string, unknown> },
  signal: AbortSignal,
) => Promise<JudgedDecision | undefined> {
  return async (policy, ask, signal) => {
    const actionClass = JUDGED_ADVICE_CLASSES[ask.about];
    const base = { kind: actionClass, advisory: true };
    const candidates = (policy.judged ?? []).filter((rule) => rule.advice === ask.about);
    if (candidates.length === 0) return undefined;
    let evidence: string;
    try {
      evidence = JSON.stringify(ask.evidence);
    } catch {
      return { ...base, verdict: "outside-envelope" };
    }
    const input: PlainRuleJudgeInput = {
      rules: candidates.map((r) => ({ ruleId: r.ruleId, ruleRevision: r.ruleRevision, criterion: r.criterion })),
      restrictions: { deny: false, ask: false },
      action: {
        kind: actionClass,
        title: ask.title,
        locations: [],
        inWorkspace: false,
        targetsVerified: false,
        advice: { about: actionClass, evidence },
      },
    };
    // More than the judge reads whole is not sent cut: the person decides it without a recommendation.
    if (Buffer.byteLength(evidence, "utf8") > DEFAULT_PLAIN_RULE_LIMITS.maxCommandBytes)
      return { ...base, verdict: "outside-envelope" };
    if (!disclosable(input, options.redact)) return { ...base, verdict: "outside-envelope" };
    let outcome: PlainRuleJudgeOutcome;
    try {
      outcome = await options.judge(input, signal);
    } catch {
      return { ...base, verdict: "unavailable" };
    }
    return {
      ...base,
      verdict: outcome.verdict,
      ...(outcome.outcome === "advise" && outcome.ruleId ? { ruleId: outcome.ruleId } : {}),
      ...(outcome.reasonCode ? { reasonCode: outcome.reasonCode } : {}),
      judgeConfigRef: outcome.judgeConfigRef,
    };
  };
}
