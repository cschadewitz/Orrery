# Can Claude write a whole workflow graph?

**A test, not a feature.** Result note for #2441, step 1 of one-off workflows (#2440). The plan is
that the coordinator writes a workflow graph for one task and runs it after one approval. That only
works if the model can write a valid graph in one piece, so this is measured first.

## How it is tested

- **Six plain tasks** (`packages/cli/test/one-off-graph-tasks.ts`): a straight run, a review loop,
  parallel branches, a gate, a decision and a call to a published workflow. The words of a task never
  name the step type it needs.
- **The format** (`ONE_OFF_GRAPH_FORMAT` in `packages/cli/test/one-off-graph-check.ts`): about 3,250
  characters, limited to the steps a one-off graph may use. The model reads it
  as the description of the tool's `graph` argument.
- **One tool**, a stand-in for the future `check_one_off_workflow` (#2442). It takes a complete
  graph and returns every problem with its place. Each task gets a fresh session and two tries.
- **The route** is the coordinator's own: the Claude Agent SDK, opened with no tools but this one.

Nothing is stored or started.

A graph is valid when `WorkflowDefinitionSchema` and `validateWorkflow` take it, and:

- every agent, role and published workflow it names exists;
- it holds no plugin, command or code review step, hook or secret, and no workflow picked while the
  run goes;
- it has no field the schema would ignore. An edge with `condition` instead of `when`, for example,
  passes the schema and is read as an edge with no condition.

A model may name the graph or give it an id or version. Orrery sets those, so they are ignored and
are not a problem.

## The bar

A graph passes when it is valid and has the core structure its task asks for, in steps the run can
reach: two agent steps, a loop, parallel branches, a gate or a decision whose answer changes where
the run goes, or a call to the named workflow. The check cannot tell the model that the structure is
wrong, so a valid graph of the wrong shape ends that task. Validity alone is counted beside it.

At least five of the six graphs must pass by the second try. Below that, the format is changed and
tested again before the rest relies on it. Beyond that structure, nobody judges whether a graph is a
good plan.

## Result

Not run with a real model yet.

## What building it showed

The schema's own message is no help to a model that gets a step wrong. For a mistake anywhere in a
step, such as an agent step without `agent`, it answers that `type` must match `custom:...`. The
check here reads the step against its own type and names the field. #2442 needs the same.

## Run it

- `pnpm vitest run packages/cli/test/one-off-graph-authoring-2441.test.ts` checks the format, the
  check and the counting with a scripted session. It runs in ordinary CI.
- With `ORRERY_CLAUDE_SDK_CLAUDE` naming a Claude Code, it also runs all six tasks through it with a
  scripted local model. The `stand-in` job of `memory-live-acceptance.yml` does this. No key, no spend.
- The real run is that workflow's `one-off-graphs` live case, dispatched by hand on `main` with
  `live: true`. The capped proxy stops it at an estimated $3. `live_model` picks the model
  (`claude-haiku-5-5` by default). Every graph is kept as the `one-off-graphs-live-2441` artifact.
