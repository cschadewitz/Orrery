# Evals (incubating)

An eval tells you whether a change to a prompt, a model or a workflow made it better. You write a
few cases, say which versions to compare and how to check a result, and Orrery runs every case
several times with each version. The report says which version did better, or that the trials cannot
tell.

> **Trials are real runs.** They use your agents and cost money. Whatever the workflow does outside
> its checkout happens again in every trial: if it opens a pull request, 24 trials open 24. Before you
> run a suite, read [what a trial can touch](#what-a-trial-can-touch).

Evals are **incubating**: off, and likely to change. Turn them on in one terminal with
`export ORRERY_INCUBATING=evals`. The design is [ADR 0017](adr/0017-evals.md).

| Word | Meaning |
| --- | --- |
| Suite | A file you write, `evals/<id>.yaml` beside `orrery.config.yaml` |
| Target | What is tested: a workflow, or one prompt template |
| Case | One set of inputs, and what a good result looks like |
| Variant | One version to compare. The first is the baseline |
| Grader | A check that passes or fails a finished trial |
| Trial | One case, run once with one variant |
| Experiment | One execution of a suite: cases x variants x repeats |

## Your first experiment

You need Linux, because each trial gets a checkout of its own ([other systems](#limits)), and an ACP
agent that is signed in. [`examples/evals`](../examples/evals/README.md) holds a review prompt, four
cases, and a weaker copy of the prompt to compare it with. Its README has the steps:

1. Copy the directory and make its `project/` a git repository.
2. `orrery eval validate` checks the suite. `orrery eval plan review-house-rules` lists its 24 trials.
   Neither starts an agent.
3. `orrery eval run review-house-rules` shows what will run and what will be sent where, asks, and
   then runs it. The report is printed at the end.

`orrery eval show` lists your experiments, and `orrery eval show <experiment>` prints a report again.
A trial's run id is in the report: `orrery status <run>` and `orrery events <run>` show it like any other run.

## Write a suite

```yaml
id: review-house-rules # the same as the file's name
target: { workflow: review-change }

variants:
  - { id: baseline } # the workflow as it stands
  - { id: weaker, overrides: { templatePack: weaker } }
  - { id: other-model, overrides: { model: claude-sonnet-5-5 } }

cases:
  - id: own-retry-loop
    vars: { change: "..." } # the workflow's inputs, as you would start it with
    graders:
      - { id: asks-for-changes, type: field, artifact: review, field: verdict, equals: changes-requested }

graders: # for every case
  - { id: finished, type: outcome }

repeats: 5
limits: { concurrency: 2, trialTimeoutMs: 300000, maxCostUsd: 5 }
```

**Variants** change what any run can be started with: the model, which agent plays a role, or a
[template pack](WORKFLOWS.md#prompt-template-packs). To try a prompt, put the new version in a pack.
Nothing in use is edited. A variant can also name another workflow or version:
`workflow: { id: review-change, version: "2" }`. Change one thing per variant, or you will not know
which change mattered.

**Cases** should look like your real work. Take them from runs that went wrong:
`orrery eval case <run>` prints a finished run as a case, with suggested checks for you to correct.
Add at least one case where the right answer is the other one. A review prompt that always asks for
changes passes every case that has a fault in it.

**Keep the answers where the agent cannot read them.** An agent can read its checkout. If the suite is
in the repository that trials check out, so are the expected results. The example's workspace checks
out `project/` only.

**Answers.** A workflow that stops at a gate needs an answer: `answers: { approve-plan: approve }`, by
node and option id, for the suite or for one case. They answer the workflow's own gates and decisions
only. A tool permission or an agent's question stops the trial as *needs a person*, so allow or refuse
the tools the agent will want in your
[permission rules](WORKFLOWS.md#permissions) first.

## Choose graders

A trial passes when every required grader passes. Prefer the first one here that can tell:

| Type | Passes when | Example |
| --- | --- | --- |
| `outcome` | the run ended as expected | `{ id: finished, type: outcome }` |
| `field` | a field of an artifact has a value, one of several, or a number in a range | `{ id: approves, type: field, artifact: review, field: verdict, equals: approve }` |
| `text` | an artifact contains, does not contain or matches some text | `{ id: names-it, type: text, artifact: review, contains: withRetry }` |
| `usage` | it stayed within a number of turns, a time or a reported cost | `{ id: quick, type: usage, maxDurationMs: 60000 }` |
| `expression` | an [expression](DATA-MODEL.md#expression--template-context) over the run and `case` is true | `{ id: same, type: expression, when: "artifacts.review.verdict == case.expected" }` |
| `judge` | a model, reading artifacts against your rubric, says so | below |

`required: false` records a grade that decides nothing, which is a good way to try a grader out.
`orrery eval grade <experiment>` grades finished trials again without running them again.

Use a **judge** only for what the others cannot check, such as whether an explanation is right:

```yaml
- id: explains-why
  type: judge
  agent: { role: reviewer }
  artifacts: [review]
  rubric: Pass when the review says which rule is broken and why it matters here. Fail when it only restates the change.
```

The judge's model is sent those artifacts, the rubric, and the case: its description, inputs and
expected result. `plan` and `run` name each judge and what it is sent before anything goes. A judge
that fails or is unsure leaves the trial *ungraded*, never passed. A judge can also be wrong: read
some of its reasons before you believe its totals, and keep the same judge for every variant.

## How many repeats

The same prompt gives different results from one run to the next, so one good run shows little. More
trials let the report see smaller differences. If the baseline passes every time, another variant is
found worse when it passes at most:

| Cases x repeats | Trials for each variant | Found worse at |
| --- | --- | --- |
| 1 x 4 | 4 | 0 of 4 |
| 4 x 3 | 12 | 7 of 12 |
| 4 x 5 | 20 | 14 of 20 |
| 10 x 5 | 50 | 44 of 50 |
| 20 x 5 | 100 | 94 of 100 |

That is for two variants. Each one more needs a somewhat larger difference, and so does a baseline
that sometimes fails. With one case and three repeats nothing can be found better or worse;
`plan` and `run` say so when a suite has too few. More cases
are worth more than more repeats, because they also show whether a change helps in general. Start with
3 repeats to see that the suite works, then raise them for the answer.

## Read the report

- **better** or **worse**: the difference is larger than chance would explain, on these cases. It says
  nothing about cases you did not write.
- **not clear**: these trials cannot tell. It does not mean the variants are equally good. The line
  says why: it could be chance, too many trials gave no pass or fail, or the experiment stopped early.
  Look at the interval: `-33 to +33 points` means that a large difference either way is still
  possible. Add cases or repeats if a difference of that size would matter to you. Decide how many
  trials you want before you start; running again until the answer suits you finds differences that
  are not there.
- **ungraded**, **needs a person** and **did not run** are never counted as passes, and widen the
  interval. Fix their cause before you read anything into the rates.

Read some of the failed trials. Often the case or the grader is what is wrong. When a trial's run
failed, the report names the step and its error. That text can hold paths from your computer, so read a
report before you post it anywhere.

**In CI.** `run` and `show` take `--not-worse` and `--min-pass-rate 0.9`, and `run` needs `--yes`
without a terminal.

| Exit code | Meaning |
| --- | --- |
| 0 | what you asked for holds |
| 1 | the suite is invalid, you said no, or the command could not run |
| 2 | a variant is worse, or a pass rate is too low |
| 4 | not clear |
| 5 | the experiment is incomplete |

## What it costs

`plan` says how many trials there are. A trial costs what one ordinary run of the workflow costs, and
each judge adds an agent session for each trial it grades. Run the workflow once and multiply.

`limits.maxCostUsd` stops *new* trials once the agents have reported that much. It does not stop the
ones already running, and it knows only what agents report: an agent that reports no cost is not
counted, and the report says so. If Orrery is stopped while a judge is answering, that answer can be
charged, be missing from the experiment, and be asked for again on `resume`. So the recorded cost is
not your bill, and this limit is not a cap on it. Set a limit at your provider as well.

Ctrl-C cancels an experiment. If Orrery was stopped in the middle, `orrery eval resume <experiment>`
goes on without starting any trial twice. A judge may be asked again. Only the person who started an
experiment can resume, cancel or grade it from the command line.

## What a trial can touch

A trial is an ordinary run with the same permission rules and sandbox. Its own checkout keeps trials
out of each other's files, and that is all it does. A trial can still do what your workflow and rules
allow: push a branch, open a pull request, post a message, change a database, or write elsewhere on
the computer. No one is asked again for each trial.

Before you run a suite against a workflow that does such things, do one of these:

- test a workflow that stops before that step, or test the prompt by itself;
- refuse the tools it would use, as the example refuses `execute` and `fetch`;
- give it credentials for a test account.

Trials do not read project memory or add to it, and run lists leave them out
(`orrery runs --eval-trials` shows them). Two things are as in any other run: an agent's own memory,
which is a setting of the agent, and your [hooks](hooks.md), which run for every trial.

A suite is a plain file, and each experiment keeps a copy of it. Do not write secrets in one.

## Test one prompt

`target: { template: review/change, agent: { role: reviewer } }` tests a prompt template without a
workflow around it. `vars` are the template's variables. A variant's template pack still replaces it. A
grader reads the one artifact the prompt makes, by the kind its template says it `produces`, or
`result`.

If the template reads what an earlier step made, the case gives it as `artifacts`, name to text:

```yaml
cases:
  - id: small-change
    vars: { change: Add a retry to the client }
    artifacts:
      spec: |
        ---
        risk: low
        ---
        Retry twice, then give up.
```

The template finds it as `artifacts.spec.content` or `inputs.spec.content`, and front matter as
`artifacts.spec.data.risk`. It has no `path`, because there is no file. A case may give up to 20
artifacts of up to 200,000 characters each. They are plain text in the suite, and nothing checks them
for secrets.

`validate` refuses a suite whose case leaves out a value or an artifact the prompt would show. A
template that reads the run's request cannot be tested this way: test its workflow.

## In the app

**Evals** is in the app's sidebar while the daemon it is connected to runs with the flag on
(`ORRERY_INCUBATING=evals` where `orrery serve` starts). The app calls variants *versions*.

- **Make a suite.** Choose **New suite…** beside the list of suites, or **Edit** on one you have. Fill
  in what is tested, the versions, the cases, the graders, and how it runs. The number of trials stays
  at the top, and a problem is shown beside its field. A suite can be saved before it can run.
- **Save it.** **Save** writes `evals/<id>.yaml` and changes only what you edited, so comments in the
  file stay. A new suite never replaces a file that is there. If someone else changed the file since
  you opened it, nothing is saved: **Reload** puts your changes on the new file for you to check and
  save. The form does not show the `artifacts` of a [prompt's case](#test-one-prompt). Saving keeps
  them; edit them in the file.
- **Make a case from a run.** On a finished run's page, choose **Make an eval case…** and the suite it
  belongs in, or start a new one with it. The suite opens with the case added and not yet saved.
  Correct what the case expects first: the run it came from may have been wrong.
- **Run it.** **Start an experiment…** shows the versions, limits, warnings and what each judge is sent.
  Nothing starts until you choose **Start 24 trials**, or however many it is. On the experiment's page,
  **Cancel experiment…** ends it for good, and **Continue** goes on with one that stopped part way.
- **Read it.** The page starts with whether each version is better, worse or not clear, then shows the
  versions side by side and every case by version. Open a cell for its trials, their grades and the
  reasons. From there, **Open run** shows a trial's run and **Compare…** puts two trials next to each
  other.

## Limits

- Checkouts for each trial need Linux, a `git-worktree` workspace on Orrery's own computer, and
  `isolateRoots: true`. On Windows and macOS, say `workspace: shared` in the suite. Its trials run one
  at a time in the workspace itself, and because one may affect the next, the report gives counts and
  rates but calls no variant better or worse.
- A workflow that requires a protected input cannot be tested, because a suite must not hold its value.
- A credential limited to named workflows cannot run a suite that tests a prompt by itself. The workflow
  Orrery writes around the prompt is not one of those named.
- A case can start from a branch or tag (`gitRef: refs/tags/v1.2.0`), not from a bare commit.
- At most 200 cases, 10 variants and 50 repeats. More than 200 trials needs `limits.maxTrials`.
- Only a person starts an experiment. There is no schedule, and no agent can start one.
- A grader cannot run a command. Let the workflow run it and grade the artifact it leaves.

## Before evals become experimental

For maintainers: the evidence the promotion pull request needs (#2463).

| What | Evidence |
| --- | --- |
| With a real model, a weaker prompt is found worse and an identical one is not | [run 52666600581](https://github.com/cschadewitz/Orrery/actions/runs/52666600581) on Claude Haiku 5.5, 2026-12-30: 3 of 12 against 12 of 12, "worse"; the identical one 12 of 12, "not clear"; all 18 judge answers agreed with the fixed checks. One suite of four cases, through the CLI on Linux, with the same model as reviewer and judge: it says nothing about another model or the app |
| What that run cost | the agents reported about $0.10, of which $0.02 for the judge. The proxy counted $3.81 for the same 144 calls, at dearer prices on purpose; none was refused, over its reservation or left open. Both are estimates: neither is the provider's bill, or a limit on what another run costs |
| The same path in CI, without a model | `evals-acceptance.yml`, `stand-in` |
| Someone new to evals reaches a finished experiment with this page alone | **not yet done** |
| A stop in the middle, a cancel, and the cost limit each end as this page says | tests of the runner (#2471) and the commands (#2473) |
| A suite can be written, run and read in the app | built and driven in the real app (#2475, #2476). [In the app](#in-the-app) was checked against the app's source; **nobody has followed it yet** |
| No open bug in the main path | issues labelled `ship-group:evals` |

The flag needs this `warning` when it is promoted, since turning it on is what makes the risk real:

> Evals run your workflow for real, many times. Every trial costs money, and anything the workflow
> does outside its checkout, such as opening a pull request, happens in every trial. A model judge is
> sent the artifacts and cases it grades.
