/**
 * Who may see and run evals (#2474). The guard has already asked for the method's own permission
 * (operations.ts); what is left depends on which workflows an experiment runs and who started it.
 */
import type { EvalSuite, ExperimentState, MutationActor } from "@orrery/core";
import { authForbidden, authRequired } from "../auth/errors.js";
import { principalOf } from "../auth/guard.js";
import { holds, workflowAllowed, type Permission, type Principal } from "../auth/principal.js";
import type { MethodContext } from "../methods.js";

/** The workflows an experiment or a suite runs. `undefined`: they cannot be told. */
export type Workflows = readonly string[] | undefined;

/**
 * A suite that tests a prompt template runs a workflow Orrery made for it (#2472). No scope is about
 * that one, so only a credential for every workflow may see or run it.
 */
export const experimentWorkflows = ({ suite, pins }: ExperimentState): Workflows =>
  "template" in suite.target ? undefined : Object.values(pins.workflows).map((workflow) => workflow.id);

/**
 * Whether an experiment's record names the workflow of every variant, the one made for a prompt
 * included. Without that nobody can tell what they would allow, so nothing more of it runs or is
 * graded, whatever the credential. It can still be read and cancelled.
 */
export const namesItsWorkflows = ({ suite, pins }: ExperimentState): boolean =>
  suite.variants.length > 0 && suite.variants.every(({ id }) => !!pins.workflows[id]?.id);

/** As `experimentWorkflows`, before there is an experiment. */
export const suiteWorkflows = (suite: EvalSuite): Workflows => {
  const { target } = suite;
  if ("template" in target) return undefined;
  return [target.workflow, ...suite.variants.flatMap((v) => (v.workflow ? [v.workflow.id] : []))];
};

/** An empty list says no more about what runs than none does, so it allows nobody more. */
const allows = (principal: Principal, workflows: Workflows): boolean =>
  principal.scope.workflows === "*" ||
  (!!workflows?.length && workflows.every((id) => workflowAllowed(principal.scope, id)));

export const mayReadExperiment = (principal: Principal, workflows: Workflows, owner: string | undefined): boolean =>
  holds(principal, "runs.read") &&
  allows(principal, workflows) &&
  (principal.scope.runs === "all" || owner === principal.id);

/**
 * Whether trials may be started for this principal. One that sees only the runs it started is a bot,
 * a trigger or another daemon (the `client` preset), never a person.
 */
export const mayRunExperiment = (principal: Principal, workflows: Workflows): boolean =>
  holds(principal, "runs.start") && principal.scope.runs === "all" && allows(principal, workflows);

/** One verified caller of an `evals.*` method, for the length of that call. */
export class EvalsCaller {
  constructor(
    readonly actor: MutationActor,
    private readonly bound: Principal,
    private readonly latest: () => Principal,
    private readonly person: boolean,
  ) {}

  /**
   * Whether `test` holds for the principal the call came with and for its credential as it is now:
   * the first may be narrower than the credential, and the second may have been narrowed since.
   */
  is(test: (principal: Principal) => boolean): boolean {
    return test(this.bound) && test(this.latest());
  }

  holds(permission: Permission): boolean {
    return this.is((principal) => holds(principal, permission));
  }

  reads(workflows: Workflows, owner?: string): boolean {
    return this.is((principal) => mayReadExperiment(principal, workflows, owner));
  }

  /** Every experiment there is, whatever it runs. */
  get readsAll(): boolean {
    return this.is((principal) => mayReadExperiment(principal, undefined, undefined));
  }

  /** Refuse anyone but a person, by the route the call came and by what its credential is for. */
  requirePerson(): void {
    if (!this.person || !this.is((principal) => principal.scope.runs === "all")) throw authForbidden();
  }

  requirePermissions(...permissions: Permission[]): void {
    if (!permissions.every((permission) => this.holds(permission))) throw authForbidden();
  }

  requireRun(workflows: Workflows): void {
    this.requirePerson();
    if (!this.is((principal) => mayRunExperiment(principal, workflows))) throw authForbidden();
  }
}

/** The caller behind an invocation. `current` is the principal an actor's credential gives now, if any. */
export function evalsCaller(
  invocation: MethodContext,
  current: (actor: MutationActor) => Principal | undefined,
): EvalsCaller {
  const bound = principalOf(invocation);
  if (!bound) throw authRequired();
  const { principal, meta } = bound;
  const actor: MutationActor = {
    principalId: principal.id,
    ...(principal.credentialId ? { credentialId: principal.credentialId } : {}),
  };
  const latest = () => {
    const now = current(actor);
    if (!now) throw authRequired();
    return now;
  };
  // A person's own client calls over HTTP or the socket. An approved coordinator action and a hook
  // carry `via`, whichever way they come.
  const person = (meta.transport === "http" || meta.transport === "socket") && meta.via === undefined;
  return new EvalsCaller(actor, principal, latest, person);
}
