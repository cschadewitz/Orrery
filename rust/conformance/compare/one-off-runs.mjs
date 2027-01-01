/**
 * Starts approved one-off workflows (#2444) in a workspace, as the coordinator's gateway will, and prints
 * `{ runs: { name: { runId, workflowId } } }`. No request reaches `oneOffStart` yet: a daemon can only find
 * such runs in its store. Arguments: the workspace, and a JSON file of
 * `{ name: { graph, inputs, until, max } }`, `until` being the state of the run in which it is left there, and
 * `max` the most turns of an agent that it takes before it asks.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { bootstrap } from "../../../packages/cli/dist/bootstrap.js";
import { checkOneOffWorkflow, oneOffReach, oneOffWorkflowId, silentLogger } from "../../../packages/core/dist/index.js";
import { AdmissionRetryModel } from "../../../packages/daemon/dist/admission-retry.js";
import {
  Authorizer,
  daemonExecutionRuntime,
  oneOffStart,
  openAuthDirectory,
  orchestratorResolver,
} from "../../../packages/daemon/dist/index.js";
import { PausingHumanInput, workflowRevision } from "../../../packages/engine/dist/index.js";
import { workspaceIdentity } from "../../../packages/store/dist/index.js";

const [, , workspace, file] = process.argv;
const app = await bootstrap({ cwd: workspace, logger: silentLogger });
const { orchestrator, generations } = app;
orchestrator.humanInput = new PausingHumanInput();
const { credentials, ownership } = openAuthDirectory(join(workspace, "auth"));
const workspaceId = await workspaceIdentity(join(workspace, ".orrery"));
const resolver = orchestratorResolver(orchestrator);
const runtime = daemonExecutionRuntime({ instanceId: "one-off", workspaceId, orchestrator, credentials, ownership });
orchestrator.liveInput = runtime;
orchestrator.admissionExecution = { authorize: (policy) => runtime.authorizeAdmissionExecution(policy) };
const driven = [];
const admissions = new AdmissionRetryModel({
  claims: app.retryClaims,
  direct: app.directAdmissions,
  requests: app.program.submissions,
  checkpoints: app.checkpointAdmissions,
  orchestrator,
  execute: async (runId, authority) => {
    const task = runtime.withResumeAuthority(runId, authority, () => orchestrator.run(runId));
    driven.push(task);
    await task;
  },
  executionFailed: () => {},
});
const start = oneOffStart({
  workspaceId,
  authorizer: new Authorizer({ resolver, ownership }),
  principal: async ({ credentialId }) => credentials.current(credentialId).principal,
  admissions,
  generations,
  workflows: orchestrator.stores.workflows,
});
const { credential } = await credentials.issue({ principal: "dana", preset: "owner" });

const runs = {};
for (const [name, { graph, inputs, until, max = 9 }] of Object.entries(JSON.parse(readFileSync(file, "utf8")))) {
  const context = generations.validationContext();
  const checked = checkOneOffWorkflow({ graph, inputs }, context);
  if (!checked.ok) throw new Error(`${name}: ${JSON.stringify(checked.validation.errors)}`);
  const via = { coordinator: "thr_01J00000000000000000000000", action: `act_${name}` };
  const answer = await start({
    task: `The one-off task ${name}`,
    graph,
    inputs,
    turnLimit: { max },
    graphRevision: checked.revision,
    configGeneration: generations.current.snapshot.id,
    workflows: oneOffReach(checked.graph, context.workflow).reached.map(({ definition }) => ({
      id: definition.id,
      version: definition.version,
      revision: workflowRevision(definition),
    })),
    approver: { principalId: "dana", credentialId: credential.id },
    via,
    check: () => {},
  });
  if (answer.state !== "started") throw new Error(`${name}: ${JSON.stringify(answer)}`);
  const { runId } = answer;
  while (driven.length === 0) await new Promise((resolve) => setTimeout(resolve, 10));
  await driven.pop();
  const { status } = await orchestrator.getSummary(runId);
  if (status !== until) throw new Error(`${name} is ${status}, not ${until}`);
  runs[name] = { runId, workflowId: oneOffWorkflowId(via.action, checked.revision) };
}
await ownership.flush();
runtime.close();
console.log(JSON.stringify({ runs }));
process.exit(0);
