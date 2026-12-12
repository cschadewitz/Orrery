/**
 * A daemon's read side with something behind every agent-ui data source (#1968): runs of two
 * workflows owned by different principals and by nobody, open gates, claims, two plans, agents
 * and workflows, all behind the real guard over the real method table.
 *
 * `call` is a direct call to a method as a principal, exactly what a socket or HTTP caller
 * gets. The tests hold `ui.data.query`'s answers to it: never a row or a count it would not give.
 */
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  TemplateRegistry,
  WorkflowRegistry,
  parseWorkflow,
  silentLogger,
  type OrreryEventInput,
  type PlanOrigin,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, PlanService } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { UI_DATA_SOURCES, type UiBinding, type UiBindingResult } from "@orrery/protocol";
import { AgentModel, ReadModel, methodsFor, type MethodContext } from "../src/index.js";
import {
  Authorizer,
  MemoryAuditSink,
  OwnershipStore,
  PRESETS,
  bindPrincipal,
  orchestratorResolver,
  type Principal,
  type ResourceScope,
} from "../src/auth/index.js";
import { resolveUiBindings } from "../src/ui/data/index.js";

/** Text that must never reach a view: planted wherever a source might be tempted to read it. */
export const CANARIES = {
  launchVar: "CANARY-launch-var-9f3a",
  agentOutput: "CANARY-agent-output-71bc",
  artifactBody: "CANARY-artifact-body-52de",
  errorText: "CANARY-error-text-c0a1",
  waitingDetail: "CANARY-waiting-detail-88f2",
  completionMessage: "CANARY-completion-message-4d7e",
  decisionQuestion: "CANARY-decision-question-13b9",
  riskMitigation: "CANARY-risk-mitigation-6e20",
  agentCommand: "CANARY-agent-command-a7c4",
  // Spec 1.1 (#1976): beside what the two graphs read.
  nodeDescription: "CANARY-node-description-3b8d",
  edgeLabel: "CANARY-edge-label-e5f1",
  workflowVar: "CANARY-workflow-var-07aa",
  dependencyRationale: "CANARY-dependency-rationale-d219",
} as const;

const gated = (id: string) => `
id: ${id}
name: ${id} workflow
start: s
vars: { secret: "${CANARIES.workflowVar}" }
nodes:
  s: { type: start }
  gate: { type: gate, name: "Ship it", description: "${CANARIES.nodeDescription}", question: "Ship ${id}?", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'", label: "${CANARIES.edgeLabel}" }
  - { from: gate, to: held }
`;

const PLANNER: PlanOrigin = { kind: "decomposition", actor: "planner" };
const meta = { transport: "socket" as const };

export function principal(id: string, permissions: readonly string[], scope: ResourceScope): Principal {
  return { id, kind: "credential", credentialId: `cred-${id}`, permissions: new Set(permissions) as never, scope };
}

export type UiDataFixture = Awaited<ReturnType<typeof uiDataFixture>>;

export async function uiDataFixture() {
  const clock = new FakeClock(Date.UTC(2026, 11, 10, 12, 0, 0));
  const stores = memoryStores(clock);
  const workflows = new WorkflowRegistry()
    .register(parseWorkflow(gated("gated")))
    .register(parseWorkflow(gated("other")));
  const orchestrator = new Orchestrator({
    stores,
    clock,
    agents: new AgentRegistry(clock)
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "builder", command: CANARIES.agentCommand, hostId: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "reviewer", command: "review", hostId: "local" })),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    logger: silentLogger,
    lease: { ttlMs: 120_000 },
  });
  const plan = new PlanService({ stores, clock, logger: silentLogger, defaults: { planKey: "sso", planName: "SSO" } });
  const sso = await plan.ensurePlan({ key: "sso", requestId: "req-1" }, PLANNER);
  const registered = await plan.registerWorkItems(
    sso.id,
    {
      requestId: "req-1",
      items: [
        { slug: "auth-api", title: "Add the SSO callback", priority: "high" },
        {
          slug: "auth-ui",
          title: "Wire the login button",
          dependsOn: [{ on: "auth-api", rationale: CANARIES.dependencyRationale }],
        },
        { slug: "auth-store", title: "Choose the session store", dependsOn: ["decision:datastore"] },
        { slug: "auth-crypto", title: "Rotate the signing keys", risks: ["key-leak"] },
        { slug: "auth-spike", title: "Spike the provider SDK" },
      ],
      risks: [
        {
          key: "key-leak",
          title: "Signing key could leak",
          category: "security",
          likelihood: 4,
          impact: 5,
          affects: ["auth-crypto"],
          mitigation: CANARIES.riskMitigation,
        },
      ],
      decisions: [
        {
          key: "datastore",
          title: "Where sessions live",
          question: CANARIES.decisionQuestion,
          criteria: [{ key: "latency", name: "Latency", weight: 1 }],
          options: [{ key: "cookie", name: "Signed cookie", scores: { latency: 9 } }],
          blocks: ["auth-store"],
        },
      ],
    },
    PLANNER,
  );
  const items = Object.fromEntries(registered.items.map((item) => [item.slug, item.id]));
  await plan.updateWorkItem(items["auth-spike"]!, { status: "done" }, PLANNER);
  const billing = await plan.ensurePlan({ key: "billing", requestId: "req-2" }, PLANNER);
  await plan.registerWorkItems(
    billing.id,
    { requestId: "req-2", items: [{ slug: "invoices", title: "Send invoices" }] },
    PLANNER,
  );

  const ownership = new OwnershipStore();
  const start = async (workflowId: string, owner?: string) => {
    clock.advance(60_000);
    const { run } = await orchestrator.startAndRun({ workflowId, vars: { token: CANARIES.launchVar } });
    if (owner) ownership.record(run.id, owner);
    return run.id;
  };
  const append = async (input: OrreryEventInput) => (await stores.events.append(input)).seq;
  /** A finished run written as the engine would have: created, started, then how it ended. */
  const finished = async (runId: string, workflowId: string, owner: string | undefined, end: OrreryEventInput) => {
    clock.advance(60_000);
    const payload = {
      workflowId,
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/tmp" },
      vars: { token: CANARIES.launchVar },
    };
    await append({ type: "run.created", runId, payload });
    await append({ type: "run.started", runId, payload: {} });
    await append(end);
    if (owner) ownership.record(runId, owner);
    return runId;
  };

  const runs = {
    alice: await start("gated", "alice"),
    aliceOther: await start("other", "alice"),
    bob: await start("gated", "bob"),
    legacy: await start("other"),
    aliceFailed: await finished("run-alice-failed", "gated", "alice", {
      type: "run.failed",
      runId: "run-alice-failed",
      payload: { error: { code: "AGENT_TRANSPORT", message: CANARIES.errorText } },
    }),
    bobDone: await finished("run-bob-done", "other", "bob", {
      type: "run.completed",
      runId: "run-bob-done",
      payload: { outcome: "success", message: CANARIES.completionMessage },
    }),
  };
  await stores.claims.claim({
    workItemId: items["auth-api"]!,
    runId: runs.alice,
    branch: "auth-api",
    at: clock.isoNow(),
  });
  await stores.claims.claim({ workItemId: items["auth-ui"]!, runId: runs.bob, branch: "auth-ui", at: clock.isoNow() });

  const reads = new ReadModel({ orchestrator, plan, clock });
  const audit = new MemoryAuditSink();
  const authorizer = new Authorizer({ resolver: orchestratorResolver(orchestrator), ownership, audit });
  const ctx: MethodContext = {
    orreryVersion: "0.0.0-ui-data",
    capabilities: ["runs.read", "plan.read"],
    reads,
    agents: new AgentModel({ orchestrator, reads }),
  };
  const table = authorizer.guard(methodsFor(ctx));

  /** A direct call to `method` as `who`: what the principal's own client would get. */
  const call = (who: Principal, method: string, params: Record<string, unknown> = {}): Promise<unknown> => {
    const entry = table[method];
    if (!entry) throw new Error(`the fixture's daemon does not answer ${method}`);
    return Promise.resolve().then(() => entry.handle(entry.params.parse(params), bindPrincipal(ctx, who, meta)));
  };
  /** The same bindings through the resolvers, as `who`, with every underlying call recorded. */
  const query = async (who: Principal, data: Record<string, UiBinding>, bindings?: string[]) => {
    const calls: { method: string; params: Record<string, unknown> }[] = [];
    const results = await resolveUiBindings({
      data,
      bindings,
      now: new Date(clock.now()),
      invoke: (method, params) => {
        calls.push({ method, params });
        return call(who, method, params);
      },
      permitted: (method) => authorizer.permittedMethods(who, [method]).length === 1,
    });
    return { results, calls };
  };
  const one = async (who: Principal, binding: UiBinding): Promise<UiBindingResult> =>
    (await query(who, { b: binding })).results["b"]!;

  const VIEW = PRESETS.viewer.permissions;
  const principals = {
    owner: principal("owner", PRESETS.owner.permissions, PRESETS.owner.scope),
    operator: principal("operator", PRESETS.operator.permissions, PRESETS.operator.scope),
    viewer: principal("viewer", VIEW, PRESETS.viewer.scope),
    /** The bounded client preset: its own runs, nothing workspace-wide. */
    client: principal("alice", PRESETS.client.permissions, PRESETS.client.scope),
    /** Every run of one workflow. */
    workflowScoped: principal("auditor", VIEW, { workflows: ["gated"], runs: "all" }),
    /** Only the runs it owns, of any workflow. */
    ownedRuns: principal("bob", VIEW, { workflows: "*", runs: "owned" }),
    /** Its own runs and one plan. */
    planScoped: principal("alice", [...PRESETS.client.permissions, "plan.read"], {
      workflows: "*",
      runs: "owned",
      plans: ["sso"],
    }),
    /** Runs and nothing else. */
    runsOnly: principal("reader", ["runs.read"], { workflows: "*", runs: "all" }),
    /** A credential that holds nothing a source reads. */
    nothing: principal("nobody", [], { workflows: "*", runs: "all" }),
  };

  return {
    clock,
    stores,
    orchestrator,
    workflows,
    plan,
    ownership,
    audit,
    authorizer,
    table,
    ctx,
    call,
    query,
    one,
    append,
    principals,
    runs,
    items,
    plans: { sso: sso.id, billing: billing.id },
    sources: Object.keys(UI_DATA_SOURCES),
  };
}
