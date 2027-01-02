# Extensibility

Every extension point is an interface in `@orrery/engine` / `@orrery/agents` / `@orrery/store` /
`@orrery/core`,
and most can be reached from a **plugin**: an ES module whose default export is an
`OrreryPlugin` (`packages/engine/src/plugin.ts`), listed under `plugins:` in `orrery.config.yaml`.

Current generation capture does not make arbitrary plugin closures reproducible.
Behavior-bearing custom executors, workspace providers, signal extractors or host
callbacks bind that generation to its bootstrap lifetime. Historical restoration
after process restart fails closed without an explicit restoration contract;
the JEV example is in this category. No-op/declarative-only plugins have a narrower
verified restoration path. Read [configuration generations](configuration-generations.md#reloadability)
before changing or restarting a deployment with admitted plugin-backed work (#394–#396).

```ts
// plugins/jira.ts
import { definePlugin, completed } from "@orrery/engine";
export default definePlugin({
  name: "jira",
  register(api) {
    api.executors.register({
      type: "custom:jira-transition",
      async execute(ctx) {
        const node = ctx.node as unknown as { issue: string; to: string };
        await transition(await ctx.render(node.issue), node.to);
        return completed({ data: { transitioned: node.to } });
      },
    });
    api.templates.registerSource("---\nid: jira/comment\n---\nSummarise {{ artifacts.review.content }}");
  },
});
```

| Extension | Interface | Where |
| --- | --- | --- |
| New node type | `NodeExecutor` → `api.executors.register()`; an optional `validate(node)` runs at load time | `engine/executors/types.ts` |
| New artifact kind | just use it in `produces.kind`; register validation in a node or plugin | `core/model/artifact.ts` |
| New prompt templates / partials | `api.templates.registerSource()` or files matched by `templates:` globs | `core/template/registry.ts` |
| New workflows | `api.workflows.register()` or files matched by `workflows:` globs | `core/workflow/load.ts` |
| Agent transport (HTTP ACP, T3 Code, in‑process) | `AgentSession` + `Orchestrator.sessionFactory` (a constructor option, not reachable from `PluginApi`) | `agents/session.ts`, `engine/orchestrator.ts` |
| Host type (containers, cloud sandboxes) | `AgentHost` → `api.agents.addHost()` | `agents/host.ts` |
| Where work happens | `WorkspaceProvider` → `api.setWorkspaceProvider()` | `engine/workspace/provider.ts` |
| Human channel (Slack, web UI, upstream ACP) | `HumanInputPort` → `api.setHumanInput()` | `engine/human-input.ts` |
| Persistence (SQLite, Postgres) | `EventStore`, `ArtifactStore`, `DocumentStore`, `ClaimStore` | `store/*.ts` |
| Expression functions | `evaluateExpression(src, ctx, { functions })` — library API only; the engine does not yet let a plugin extend the built‑ins used by `when:` and templates | `core/expr/evaluate.ts` |
| Planning signals from custom artifacts | `SignalExtractor` → `api.plan.addSignalExtractor()` | `core/plan/signals.ts` |
| Scheduling behaviour | `policy.weights` / `strategy`, or rank from `computeSchedule().priorities` | `core/plan/schedule.ts` |
| Lifecycle events and gates (experimental flag `hooks`, [Hooks](hooks.md)) | `api.lifecycle.on(event, observer)`, `api.lifecycle.gate(event, gate, { id, retainReason })`, for every gate but `tool.pre` and `permission.request`, which only hooks answer; `api.lifecycle` is absent with the flag off | `engine/lifecycle/plugin-lifecycle.ts` |
| Plan persistence | `PlanStores` (four `DocumentStore`s + `PlanJournal`) | `store/plan-store.ts` |
| Plan mutations from nodes / UIs | `PlanService` via `ctx.plan` or `api.plan` | `engine/plan/service.ts` |
| Observability | `orchestrator.subscribe()` on the event stream | `store/event-store.ts` |

Conventions that keep extensions reviewable:

- Executors return `completed()` / `failed()` and put anything routable into `result.data`
  (expressions read it as `steps.<node>.result.data.*`) or into vars via `vars.set`.
- Never write to the projection directly; append events through `ctx.emit()`.
- Anything an agent must know goes into the prompt (template) or the deliverables block,
  not into side channels.
- Nothing in the interpreter is keyed on node type: a custom node gets retries by setting
  `maxAttempts:` on the node (its executor must return `failed(..., retryable = true, "none")`:
  the last argument states the attempt did nothing outside Orrery, or `"repeatable"` that it may
  have acted but repeating it is safe; without it the attempt is assumed to have acted and is
  not repeated, see [recovery](recovery.md#side-effect-review)), and
  ends the run by returning `completed({ outcome, message })` — no `end` node needed after it.
- Custom node types are `custom:<kebab-name>`; validation of their fields is the plugin's job,
  and it has two moments. Give the executor a `validate(node)` returning
  `{ errors?, warnings? }` of `{ path?, message }` (paths relative to the node: `rubric`,
  `.questions.conflict`): `validateWorkflow` calls it for every `custom:*` node whose executor
  is registered, so `orrery validate` and bootstrap reject a malformed node up front, the way
  they reject a missing template (#308). Then parse `ctx.node` again at the top of `execute`
  and return `failed("WORKFLOW_INVALID", …, retryable = false)`, because a node can reach an
  executor without having been validated by it (a workflow registered by another plugin, an
  embedder that skips validation). The engine calls `NodeExecutorRegistry.validateNode` for
  the hook; a type nobody registered is reported as a warning, not an error.
  `packages/integrations/src/jev/` (`custom:jev-eval`, `docs/INTEGRATIONS.md`) is a worked
  plugin of this shape: one zod parse shared by `validate` and `execute`, `ctx.resolveInputs`
  for explicit inputs, an injectable provider port so the tests script the remote,
  `ctx.recordArtifact` for the durable record, and the routable part in `result.data`.
- A `HumanInputPort` receives `query.signal`, which fires when the run is cancelled while the
  question is open. Drop the request and reject with `humanInputCancelled(signal)`; the engine
  stops waiting on `cancel()` regardless, but a cooperative port avoids stranded questions.
- A daemon that is told to stop closes its agent sessions, on a plugin's `AgentHost` as on the built-in
  ones: `handle.kill()` is called with `SIGTERM`, and with `SIGKILL` if the process has not ended two
  seconds later. A process that `LocalHost` or `SshHost` started and that is still there when the process
  it was started from exits is killed with it. Your own way to start one gets no such help: what runs
  detached, in a container or on another machine without a connection that ends it, and anything else
  that a plugin started for itself **stays** unless `handle.kill()` ends it.
- A daemon that is itself killed ends nothing: an agent gets the end of its standard input and no
  signal. ACP agents end with their input. A process that ignores it stays. The next daemon does not look
  for it: it lists the run as `stale`, and an agent starts anew when the run is resumed. So start agents
  with their standard input piped, or give them another way to notice that nobody is there.

## Plugins with the Rust daemon

With the incubating flag `rust-daemon` the daemon is a Rust program, and plugins stay the JavaScript
modules they are. The daemon starts one Node process, the plugin host, when `plugins:` names any,
and all plugins run in it (`packages/cli/src/plugin-host.ts`). What they register works as before:
node types, templates, workflows, agents, roles, agent hosts, a human input port, a workspace
provider, signal extractors, observers and gates. If the process ends, because a plugin calls
`process.exit()` for example, everything that needs a plugin fails from then on, and gates count as
a refusal; restart the daemon.

A few things cannot work from another process. A plugin that tries one gets the error `NOT_SUPPORTED`,
whose message names it:

- Registering anything after `register(api)` has finished.
- Changing the plan service in place (`api.plan.listPlans = …`). Calling its methods works, from
  `api.plan` and `ctx.plan`, and so does `api.plan.addSignalExtractor()`.
- `ctx.openSession`, `ctx.prepareFork`, `ctx.resolveSubagents` and `ctx.admittedMemory`. A node that
  needs an agent can run the built-in executor of `agent`, as below, or a child workflow with
  `ctx.runChild`.
- `ctx.stores`, except for reading events and artifacts. Record through `ctx.emit()` and
  `ctx.recordArtifact()`.
- The members of `ctx.run` that need the run's secrets or its ownership (`redactSecrets`,
  `holdsProtectedValue`, `withOwnership`, …), and `ctx.run.abort`; use `ctx.signal`. What
  `ctx.logger` writes is redacted as before.
- Passing a function to the daemon, such as `inScope` for `ctx.plan.schedule()`. The `check` of
  `ctx.recordArtifact()` is the exception.
- Giving a built-in executor another context: `api.executors.get("gate").execute({ ...ctx, node })` may
  change `node` and `signal`, nothing else.

And these a plugin is not told about:

- `ctx.agents.health` knows nothing of the agents the daemon has started.
- The engine's own, optional parts of `ctx` (`promptGate`, `completionGate`, `memoryBrief`, `peers`, `live`,
  `peerBridge`, `revisionInput`, `declareRevision`) are absent.
- A configured host or a built-in executor that a plugin changes in place counts only as it is when
  `register(api)` has finished, and of a host only its methods, `spec`, `deliversSecrets` and its `fs` count,
  with the checks that `fs.bound` and `fs.remoteOwned` make.
- The daemon talks to the plugin host over standard input and output. `console` and `process.stdout`
  lead to the daemon's standard error instead, but a child process must not inherit either of the
  two (`stdio: "inherit"`).
- The plugin host ends with the daemon: up to two seconds after a daemon that was told to stop, and
  at once with one that was killed. The agents that a plugin started there with `LocalHost` or `SshHost`
  end with it, also where the daemon was killed.
