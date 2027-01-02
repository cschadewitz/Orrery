# Can Claude write a whole workflow graph?

**A test, not a feature.** Result note for #2441, step 1 of one-off workflows (#2440). The plan is
that the coordinator writes a workflow graph for one task and runs it after one approval. That only
works if the model can write a valid graph in one piece, so this is measured first.

## How it is tested

- **Six plain tasks** (`packages/cli/test/one-off-graph-tasks.ts`): a straight run, a review loop,
  parallel branches, a gate, a decision and a call to a published workflow. The words of a task never
  name the step type it needs.
- **The format** (`ONE_OFF_GRAPH_FORMAT` in `packages/core/src/model/one-off.ts`): about 4,000
  characters, limited to the steps a one-off graph may use. The model reads it
  as the description of the tool's `graph` argument. The coordinator's own `check_one_off_workflow`
  carries the same text in its tool description, followed by where the names in a graph come from.
  The six tasks have not been measured with that ending.
- **One tool**, `check_one_off_workflow`, over Orrery's own check of a one-off graph
  (`checkOneOffWorkflow`, #2442) with no daemon behind it. It takes a complete graph and returns
  every problem with its place. Each task gets a fresh session and two tries.
- **The route** is the coordinator's own: the Claude Agent SDK, opened with no tools but this one.

Nothing is stored or started.

A graph is valid when that check takes it, so what is measured is what a coordinator's graph would
meet: the workflow schema and validator, plus the limits of a one-off graph
(`packages/core/src/workflow/one-off.ts`).

## The bar

A graph passes when it is valid and has the core structure its task asks for, in steps the run can
reach: two agent steps, a loop, parallel branches, a gate or a decision whose answer changes where
the run goes, or a call to the named workflow. The check cannot tell the model that the structure is
wrong, so a valid graph of the wrong shape ends that task. Validity alone is counted beside it.

At least five of the six graphs must pass by the second try. Below that, the format is changed and
tested again before the rest relies on it. Beyond that structure, nobody judges whether a graph is a
good plan.

## Result

**Six of six on the first try, so the format is kept.** One run on 2026-12-25 with Claude Haiku 5.5
(`claude-haiku-5-5`) on Claude Code 2.1.357, at main `28025ce8`
([run 51844348305](https://github.com/cschadewitz/orrery/actions/runs/51844348305)). It took 12 model
calls, an estimated $0.36 at the proxy's rates, which are Claude Opus 5.5's list prices.

| Task | First try valid | Structure asked for | Problems | How it was built |
| --- | --- | --- | --- | --- |
| straight | yes | yes | none | two agent steps, the summary passed on as a file |
| review-loop | yes | yes | none | an edge back to the builder and a counter, no loop step |
| parallel | yes | yes | none | two branches, then the reviewer reads both files |
| gate | yes | yes | none | a gate; anything but approve ends the run as cancelled |
| decision | yes | yes | none | the reviewer's verdict in front matter picks the branch |
| published | yes | yes | none | an agent step, then the published workflow |

There were no warnings either. Read by hand, one graph falls short of what was asked: the gate task
says "show it to me", and its question only names the plan's file. The format says a question may
hold an expression, but not that `{{ artifacts.NAME.content }}` shows a file's text. #2442 should add
that when it takes the format over.

The format has changed twice since: #2442 added that sentence, and what #2447's run showed (below) made
it say how a file is named and where it is kept. The six tasks were run again on 2027-01-01 with Claude
Haiku 5.5 on Claude Code 2.1.358
([run 53113392686](https://github.com/cschadewitz/orrery/actions/runs/53113392686)), and **that run has no
result**. The text to be kept named the test's own temporary directory, the check for secrets took that for
a leak, and the test stopped before it kept or judged anything. The test now writes that directory as
`<temp>` and prints its counts first.

**With the format as it was then: again six of six on the first try.** One run on 2027-01-02 with Claude Haiku
5.5 on Claude Code 2.1.358, at main `083f880a`
([run 53231885298](https://github.com/cschadewitz/orrery/actions/runs/53231885298)). It took 12 model calls,
an estimated $0.37 at the same rates. The check reported no problems and no warnings. Read by
hand:

- The gate now shows the plan itself, with `{{ artifacts.plan.content }}`. The first run's did not.
- The review loop stops after four rounds, as asked.
- **The decision graph has a fault that the check does not see.** The steps after the decision are told to
  read the verdict at the `path` it was produced under, and do not name it under `inputs`. Orrery keeps the
  file elsewhere, so they would work without the reviewer's evidence.
- **Four of the six have a wider fault of the same kind.** A file under `inputs` is not in the agent's prompt
  unless an expression puts it there, such as `{{ inputs.plan.content }}`. None of the five steps with
  `inputs` had one, so each agent would have been told to read a file it never got. The format did not say
  this, and the hand-written graphs had the same fault.

#2770 is for both. The format says how to show a file, and its example does it. A dry run of that example proves
that the second agent is sent the first one's file. The check reads each prompt without running it, and:

- **Refuses** a listed file of which the prompt shows nothing, or only its path, a count or whether it exists;
  a prompt that shows a file the step does not list; and a prompt that names another step's file by a `path`
  under `.orrery/`.
- **Warns** when it cannot tell: a file shown only under some condition, one of several of a kind, a name picked
  while the graph runs, or a path where the workspace may have a file of its own.
- **Does not read** a step's `template`, so it says nothing of what that shows.

This is a check of how the graph is written. It is no assurance that every agent saw the whole file when the
graph ran.

**With the format and the check as they are now: six of six on the first try, and every file is shown.** One run
on 2027-01-02 with Claude Haiku 5.5 on Claude Code 2.1.358, at main `3fbc82d6`
([run 53281210157](https://github.com/cschadewitz/orrery/actions/runs/53281210157)). It took 12 model calls,
an estimated $0.39 at the same rates. The check reported no problems and no warnings. Read by hand:

- Seven steps list eight files between them, and each prompt shows each of its files whole, with
  `{{ inputs['NAME'].content }}`. In the run before, no step did.
- No prompt names another step's file by its path. Both steps after the decision now show the verdict.
- The gate shows the plan itself, and the review loop stops after four rounds, as asked.
- Nothing else was found wrong in the six.

What this does not show:

- **A correction after a problem.** No graph had one, so no real model has used the second try.
- **How often it works.** It is one sample of each task for each format, with one model.
- **That the graphs run.** None was started.

## Run it

- `pnpm vitest run packages/cli/test/one-off-graph-authoring-2441.test.ts` checks the format, the
  hand-written graphs and the counting with a scripted session. It runs in ordinary CI.
- With `ORRERY_CLAUDE_SDK_CLAUDE` naming a Claude Code, it also runs all six tasks through it with a
  scripted local model. The `stand-in` job of `memory-live-acceptance.yml` does this. No key, no spend.
- The real run is that workflow's `one-off-graphs` live case, dispatched by hand on `main` with
  `live: true`. The capped proxy stops it at an estimated $3. `live_model` picks the model
  (`claude-haiku-5-5` by default). Every graph is kept as the `one-off-graphs-live-2441` artifact.

## From a request to a finished run

The second test (#2447) is the whole path, on the built `orrery serve`: the coordinator and one worker
agent both run on a real Claude Code (`packages/cli/test/one-off-run-2447.test.ts`, Linux only).

1. The person asks for two pieces of work on a file, once, in plain words.
2. Exactly one card follows, for `run_one_off_workflow`, and nothing has started.
3. The person approves it. Nobody answers anything after that.
4. The run finishes as succeeded and is the only run. It carries the approval and the turn limit of the
   card, 30 where the card names none, and stays within it.
5. Its event log shows that one step wrote the file and that a later step completed after reading both the
   file and the notes.
6. The file has at most three lines and covers each of the three notes, in any words.
7. The Workflows list, the configuration and its files are what they were.

A run that succeeds without all of this is a failed test, also with a real model.

The worker may read and edit files in the workspace and nothing else.

### Result of the whole path

**With a real model it passes, on the second run.** One run on 2027-01-01 with Claude Haiku 5.5 on Claude
Code 2.1.358, at main `b414acbf`
([run 53112591314](https://github.com/cschadewitz/orrery/actions/runs/53112591314)). It took 9 model calls,
an estimated $0.38 at the proxy's rates, which are Claude Opus 5.5's list prices.

- The request led to one card, and nothing had started before it. After that one approval the run
  succeeded in 10 seconds and 2 turns, within the card's limit of 30
  (`orrery://run/run_57a542f5-94a2-43e4-a207-6c55d134f7ab`, on a daemon that lived only for the test).
- The first step read the notes and wrote `summary.md`. The second read both and changed nothing.
- Read by hand, the summary is right: "The release moves from the 4th to the 11th because the installer
  test is not done. Sam writes the upgrade guide by Friday. The old settings page will be dropped, and
  nobody objected."
- The Workflows list, the configuration and its files were unchanged.

This time the graph passed the file through the workspace and used no `produces`, as the format now says. So
the check had nothing to refuse, and no real model has yet corrected a graph after a refusal. The second
step had nothing to fix either. It is one run of one request with one model.

**The first run failed.** One run on 2026-12-31 with Claude Haiku 5.5 on Claude Code 2.1.357, at
main `07d3d3dc` ([run 53019154611](https://github.com/cschadewitz/orrery/actions/runs/53019154611)). It
took 8 model calls, an estimated $0.35 at the proxy's rates, which are Claude Opus 5.5's list prices.

What went right: the request led to one card and nothing ran before it. The graph had the two steps that
were asked for, the writer then the checker, and a turn limit of 4. The configuration was unchanged.

The run stopped after the first step with `ARTIFACT_MISSING`. The first step `produces` a file named
`summary`, and the second needs one named `summary.md`. The check had not said so. Two things came of it:

- **The check refuses such a graph.** A file that a step needs, or that a decision reads, has to have the
  name or kind some step gives it. The message lists the first few there are, so the model can correct it
  before the person sees a card. Which step comes first is not checked. A graph that runs a published workflow is
  left out, since that workflow's files can be read too.
- **The format says where a produced file is kept.** Orrery keeps it with the run, in a folder of its own
  beside `path`, for later steps. The graph used `produces` for the very file the person wanted in the
  workspace, so `summary.md` would not have been there even with the right name.

**With a scripted model it passes.** The scripted model writes a fixed
graph whose first step gets a date wrong, and the second step corrects it. This shows that the path works
and not that Claude takes it.

The real run is the `one-off-run` live case of `memory-live-acceptance.yml`, dispatched by hand on `main`
with `live: true`. The capped proxy stops it at an estimated $3. What happened is kept as the
`one-off-run-live-2447` artifact, passed or not.
