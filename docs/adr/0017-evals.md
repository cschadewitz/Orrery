# ADR 0017 — Evals: a trial is an ordinary run, and a variant is a launch selection

**Status:** accepted, being built behind the incubating flag `evals` (#2463)

## Context
A person who changes a prompt, a model or a workflow cannot tell whether it got better. Agent
results vary from run to run, so one good run shows little. Orrery already runs the work, records
what it cost and can start a run with another model, agent or template pack. What is missing is
running a set of cases against several versions, grading the results and comparing them.

## Decision
- **A suite is a file in the workspace**, `evals/<id>.yaml`: one target, its cases, variants,
  graders, gate answers and limits. It is reviewed and versioned like a workflow. The format is
  strict: a key it does not know is an error. `packages/core/src/model/evals.ts` is the contract.
- **A trial is an ordinary run.** It takes the same launch path, permission rules and sandbox, so
  what is measured is what people use. There is no second executor. The run is marked with its
  experiment and left out of run lists by default.
- **A variant is a launch selection.** It is the `RunOverrides` any run can be started with (model,
  role to agent, template pack), or another workflow or version. Trying a prompt edits no file in
  use. The first variant is the baseline.
- **A prompt is tested through a one-step workflow** that Orrery writes and records in the
  workflow-version store, and nowhere else: no configuration holds it and no list shows it. Its step
  uses the template as any step does, so the agent receives the same text. The step's one artifact is
  the kind the template `produces`, or `result`. Its id is reserved
  (`packages/core/src/workflow/unlisted.ts`), and the orchestrator starts it only as an eval trial.
  A value the template reads and a case leaves out is an error, unless the template asks first
  whether it is there. Where only the run can say which branch is taken, both are checked. The check
  renders within the bounds of a template preview. No variant's pack may name another kind than the
  template does. A case gives `vars`, through them a work item, and `artifacts`: the text
  of what earlier steps would have made, recorded in the run before the step that reads it.
- **An experiment is pinned and journaled.** One append-only log per experiment under
  `<store>/evals/`, a new directory, so no store format changes. The first event holds the whole
  suite, the trial plan, and the revisions it runs against. A later edit changes nothing already
  started. A trial's start is recorded, with its run id, before the run exists.
- **Trials do not see each other.** Each has its own checkout, or the experiment is refused. A suite
  may say `workspace: shared` instead; its trials then run one at a time. A trial neither reads
  project memory nor adds to it.
- **What cannot be told is never a pass.** A trial passes only when every required grader passed. A
  grader that could not tell leaves it `ungraded`; an unanswered question leaves it `needs-person`;
  one that never ran properly is `not-run`. A report counts each of these. A trial that ran out of
  time fails: the variant had its time.
- **A failed workflow is not a pass.** The journal records how each finished run ended. A trial whose
  run did not succeed fails, even when graders liked an earlier step's artifact, unless a required
  `outcome` grader says that ending was expected.
- **An answer is only for the workflow's own questions**, a gate or a human decision, and must be an
  option of every question it could reach, in every variant. It never answers a tool permission, an
  agent's question or anything else that needs a person's authority.
- **Reading nothing is not passing.** A finished run that did not make the artifact a check names, or
  made it without the field, fails that check. An artifact whose body cannot be read, a use nobody
  recorded, or a pattern that ran out of time is `ungraded`. `packages/core/src/evals/grade.ts` has
  the whole table.
- **Repeats are interleaved.** Every case and variant runs once before anything runs twice, so an
  experiment stopped early has still compared the variants evenly.
- **A suite holds no protected value.** It is a plain file and the journal copies it, so a value
  for an input a workflow declares `sensitive` is an error. A case's `artifacts` are plain text that
  nothing can check for one, so whoever writes the suite must keep protected values out of them. A
  suite that cannot be parsed is reported by line and column only, because the parsers quote the text
  around a fault.
- **Only a person starts an experiment** in the first version.

## Consequences
- Trials are real: they cost money, and whatever the workflow does outside its checkout, such as
  opening a pull request, happens once per trial. The number of trials is shown before starting.
- The cost limit stops new trials. It cannot stop a turn already running, and it knows only what
  agents report.
- The recorded spend is not a bill. A judge's reply in flight when Orrery stops can be charged, be
  missing from the journal, and be asked for and charged again when the experiment goes on.
- Trial checkouts exist only on Linux, on the daemon's own machine, today (`isolateRoots`).
  Elsewhere a suite has to say `workspace: shared`.
- Judging whole runs from outside is separate from judging an artifact inside a run to route it,
  which is what `custom:jev-eval` does (#286).

## Alternatives considered
- **A separate, lighter runner for prompts.** Faster, but it would measure something other than
  what a workflow step sends. A template is instead tested through a one-step workflow (#2472).
- **An eval as a workflow** that fans out over cases. It needs no new code to run, but the plan, the
  pins, resuming one trial and grading again without running again would all have to be built on
  top, and one failed trial is not a failed experiment.
- **Command graders.** Left out at first: a grader that runs a program needs its own sandbox. A
  workflow's own command step records its result as an artifact, which a grader can read.
