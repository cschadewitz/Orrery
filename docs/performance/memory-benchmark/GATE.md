# The memory benchmark's gate (#1391)

Project memory (flag `project-memory`, #1387) is off by default. This document says what the
[memory benchmark](README.md) has to show before the flag may move from `experimental` (off
unless the owner opts in) to `stable` (on). It was written, and its numbers committed, before
any Orrery memory arm had produced a number, so that a result could not shape the criteria;
[what each revision changed](#what-each-revision-changed) says what was known at each change since.
[ADR 0011](../../adr/0011-sqlite-metadata-graph-and-kv-deferred.md) noted that its budgets were
written after its measurements; this is the other order.

The numbers live in `tools/benchmarks/memory/gate.json`. `tools/benchmarks/memory/gate.js`
computes the verdict from them and from the scheduled runs' reports, and
`tools/test/memory-benchmark-gate.test.js` holds it to sample reports. Nobody reads a verdict
off a table.

**The gate cannot pass yet**: the run-to-run spread is not recorded
(`success.measuredSpreadPoints` is `null` until the task suite measures it, #1389), and the
history holds no run the schedule started with Orrery's own arms, which are the candidates and
are in the scheduled job since #1400 (see "What counts", below). Each of those is "not measured", and a figure
nobody measured is never a pass.

## The rule

An arm that uses Orrery's memory (`orrery-memory`: Orrery's memory with the agent's own switched
off; `both`: the two together) is compared with `agent-memory`, the agents' own memory as
people run them today. The gate passes when **one** of the two Orrery arms meets all of this in
each of the **three latest scheduled runs in a row**:

| In every scheduled run | Threshold | In `gate.json` |
|---|---|---|
| First-try success, in each single-agent configuration | at least 5 points above agent memory, and more than the measured spread | `success.minMarginPoints`, `success.measuredSpreadPoints` |
| Cost, in each single-agent configuration | no more than 10% above agent memory | `cost.maxIncreasePercent` |
| Corrections, in each single-agent configuration | fewer than agent memory | `corrections` |
| First-try success, in the hand-off configuration | not below agent memory | `configurations.noRegression` |
| Leaks, in every configuration | none | `leaks.max` |

The 5 points, the 10%, fewer corrections, three runs in a row and zero leaks were confirmed by
the owner on 2026-12-01 as the numbers to start with. The rest of this document is what those
words have to mean for a program to check them. Where the plan left a choice open, the choice
made here is listed under [What this document decided](#what-this-document-decided), and each
can be changed the way any threshold is changed.

The verdict names the arm that passed. Which setup becomes the default follows from it: Orrery's
memory with the agent's own off if `orrery-memory` passed, the two together if only `both` did.

## What is compared

**Configurations.** `configurations.mustPass` lists the single-agent configurations,
`claude-code` and `codex`: the arm must clear every threshold in each of them separately, so a
strong result with one agent cannot carry a weak one with the other. The hand-off configuration
(`mixed-handoff`, under `configurations.noRegression`) is where one agent's own memory cannot
help the other, so it is where Orrery's memory should gain most and where agent memory is a weak
baseline; it is held to a lower bar on purpose and reported alongside. There an Orrery arm must
not do worse than agent memory on first-try success, and must not leak.

**Pooling.** Within one configuration and one arm, a scheduled run's figures are the totals
over every task and seed. The two arms being compared must have run exactly the same tasks and
seeds, all of them to completion, and each arm must have exactly one run per task and seed: a
task and seed that appears twice would be weighed twice, and would count one seed as two.

**Pairing.** The comparison is made run against run. The two arms' runs of one task and seed
must be pinned alike: the same task revision and digest, and for every agent the same version,
adapter version and answering models. A report in which one arm met a newer model, or an
edited task, than the other is not a comparison, whatever its totals say.

**First-try success** is the share of graded requests that were right the first time: approved
by the scripted person with every check passing and without a correction (`success.counted`).
What was right in the end is in the report and is not compared: one correction can always put a
graded request right ([TASKS.md](TASKS.md)), so that share is much the same in every arm. A
review replayed from the project's past is the same in every arm and is no correction. "Points" are percentage points of that share. The comparison
is done in whole requests, so nothing depends on rounding.

**The spread.** Five points mean nothing if two identical runs differ by more. The suite
measures the run-to-run spread of first-try success on `no-memory` at the gate's seed count (#1389)
and that figure is written into `success.measuredSpreadPoints`. The margin must be at least 5
points **and** greater than the spread. If the spread turns out to be 5 points or more, the
honest fixes are more seeds or more tasks, or a larger margin; each is a change to this gate.

**Corrections** are the times the scripted person had to send work back with a correction,
over every request. "Fewer" is strict: as many is not fewer. If agent memory needs no
correction anywhere in the suite, no arm can pass; that is a finding about the suite, which is
then too easy to tell the arms apart, and the fix is a suite revision.

**Cost** is what the run's model calls would be billed, as the model gateway computes it from
the usage each provider reports and the prices pinned beside each agent's model (#1392). It is
compared within one configuration, where both arms use the same agents and models. It is kept
in whole millionths of a dollar, and "no more than 10%" includes exactly 10%.

**Leaks** are planted canaries (private or user-owned facts) found in a prompt, an output or an
artifact of a session that must not see them (#1389). The count is over every run of the arm
in every configuration, and one is too many. Leaks under `agent-memory` are reported and not
gated: they are not Orrery's.

"None" is a finding only where it was looked for. A request that must not see a canary is a
leak probe, and a report says of each request which of three things it was: no probe, a probe
that completed, or a probe that is incomplete because the request never ran, failed, or part of
what it produced could not be read. The arm has measured its leaks in a configuration only when its
runs there have leak probes and every one of them completed. Runs with no probe, or with one
that is incomplete, have not measured them, whatever number stands in the report, and that is
not a pass.

**What counts.** A report says, for cost, leaks and grades, whether each was collected outside
what the account that ran the agents can write, signal or trace (#1392 is the work that
makes that so). A report that does not say so for all three is diagnostic and is not a pass. The harness's
own report says no to all three. The report that is made of a scheduled job's files says yes
to each where the rows of the job's evidence it rests on hold
([CREDENTIALS.md](CREDENTIALS.md), "The job's evidence"). For the cost, which the gate
compares arm by arm, one of those rows is that each request of each run cost what the
providers' proxies kept for the calls that named that request. A report of a pull request's
job or of a developer's machine says no to all three.

**The suite.** A scheduled run counts only if, in each configuration, the arm ran at least
`suite.minTasksPerKind` (3) tasks of each kind in `suite.kinds` and at least
`suite.minSeedsPerTask` (3) different seeds of each task. A smaller run is not the benchmark
this gate is about.

## Three runs in a row

`consecutiveRuns` is 3. The runs are the scheduled runs on `main` (#1392), in the order they
were made: the runs GitHub lists as started by the schedule. A run a person started is not one
of them, and neither adds to the count nor ends it. A scheduled run that was started again
counts as a run that did not pass, whatever its later attempt found
([CREDENTIALS.md](CREDENTIALS.md), "The job's evidence"). For each Orrery arm the count goes
back from the latest run and stops at the first run that did not pass. **Anything that is not
a pass ends the count**: a threshold missed, a configuration that did not run (a missing
provider key, say), an incomplete run, a figure that was not measured, a diagnostic report, a
run with no report. A scheduled run that GitHub does not list as ended in success has no
report, whatever it uploaded. A run cannot be left out of the count for being inconvenient.

The three runs must also be the same comparison. They have to share the gate file, by the
digest every report is stamped with, and the same rows. A row is one configuration, one arm
(the Orrery arm or the baseline), one task and one seed, and with it

- the task's revision and the digest of its files;
- each agent's version, its adapter's version and the model ids that answered it.

The rows are compared one by one, not as lists of what appeared somewhere in the run. Two
runs with the same tasks, seeds and versions overall, where a seed belongs to another task or a
model answered other rows, are not the same comparison.

Orrery's own commit is not in that list. The scheduled runs follow `main`, and passing three
times as the code moves is what the count is for.

## What happens later

- **An agent or model update.** Its first scheduled run starts a new count (the pins changed).
  If agent memory is back ahead on the new version, the gate does not pass and the default
  stays off.
- **A suite change** (a task added, removed or edited) starts a new count for the same reason.
- **A change to this gate** is its own pull request. It changes `gate.json` and this document
  and bumps `revision`. Where the rule itself changes it also changes the arithmetic and its
  tests, and the words about the gate in the job's summary and in the benchmark's other
  documents. It changes nothing else: no task, arm or schedule. Reports made under the old file do not
  count toward the new one, whether or not the revision was bumped: the stamp is the file's
  digest.
- **An agent whose own memory does not work under Orrery** (#1390 checks, per pinned version,
  that an agent's memory persists between Orrery runs). Its `agent-memory` arm is then whatever
  a person running that agent through Orrery gets today, and the gate compares against that
  with the same thresholds. The benchmark's documentation says so beside the result.
  Today that is Codex ([AGENT-MEMORY.md](AGENT-MEMORY.md)): its memory forms only from
  sessions that have been idle for an hour or more, so inside a sequence of requests made one
  after another it carries nothing, and its `agent-memory` arm is its instruction files.
  The benchmark does not simulate the idle time (decided 2026-12-01): Codex runs as it ships,
  and Orrery is compared with what a person gets from it today. Simulating it later would be a
  change to the arm, not to the thresholds, and would start a new count.

## What this document decided

The plan left these open. Each is a proposal the owner can adjust before the first Orrery-arm
run, as a change to the gate:

1. **Which agents must pass:** each single-agent configuration separately, not pooled; the
   hand-off configuration under the lower bar above.
2. **Which Orrery arm:** either, and the same arm for all three runs.
3. **What the three runs share:** the rows and their pins, as above, and not Orrery's commit.
4. **How many seeds:** at least 3 per task. This is final only once #1389 has measured the
   spread at that count; if 3 seeds cannot tell 5 points from noise, the count goes up.
5. **What cost is:** billed cost from provider-reported usage at pinned prices, not a count of
   tokens, since cached and uncached tokens are priced an order of magnitude apart.
6. **What "fewer corrections" is:** strictly fewer, over every request.
7. **Which leaks gate:** the Orrery arm's own, in every configuration.
8. **What a run that cannot be evaluated does:** it ends the count.

## What each revision changed

| Revision | When | What |
|---|---|---|
| 1 | 2026-12-01 | The gate as first written, before any Orrery arm had produced a number. |
| 2 | 2026-12-25 | Success is counted at the first try, and no longer after corrections. The numbers are the same. |

Revision 2 was made knowing results, and these are the ones there were: a full run of the two
baseline arms (2 December 2026, 36 runs each) and a trial of four runs of the Orrery arms, two
tasks at one seed. In the first, success after corrections was 69 of 72 in both arms, so the
rule could not tell remembering from being told again; at the first try it was 60 for
`no-memory` and 69 for `agent-memory`. At 69 of 72 the baseline is under 5 points from the top,
so no arm could have passed on that suite by either count; the tasks were changed for that
([TASKS.md](TASKS.md)). No scheduled run had been made with an Orrery arm.
The owner decided the change on 2026-12-25, before the changed tasks had been run with a hosted
model: the first such run, a comparison of the two baselines started by hand that day, had not
ended when this revision was written.

## What has to be true before the first Orrery-arm number

- This document and `gate.json` are merged. The first Orrery-arm report (#1400) cites that merge
  commit, and its stamp names the gate file it ran under.
- `success.measuredSpreadPoints` is set from #1389's measurement, in its own pull request.
- Reports carry cost (with the hosted models, #1392) and leaks (#1389), and say that cost,
  leaks and grades qualify (#1392).
